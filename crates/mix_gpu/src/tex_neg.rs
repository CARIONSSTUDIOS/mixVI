//! mac: a `resolve` miss that brought nothing the same way as last time is
//! answered without the write lock and without asking `make` again.
//!
//! `texture_of` (`crate::metal::texture`) is the site the stall line calls
//! `resolve`, and it is 4.00 ms a frame over 3,413 calls in run c8-a. Its hit
//! path — two key builds, the read lock, the hash get — is 0.07 µs, so what a
//! frame pays is the miss path: `TEXTURES.write()`, the `BY_MEMORY` index, a
//! `make` attempt, and, when the make brings nothing, the slot left on its
//! stand-in. Every frame that same slot is asked again, in every draw that
//! names it, and it fails the same way each time:
//!
//! - a format Metal has no pixel format for (`make`'s
//!   `raw_format == mtl::INVALID`) and a dimension it has no texture type for:
//!   nothing will ever make it, so it is asked forever;
//! - a copy refused at the copy budget, which a copy leaving the cache lifts.
//!
//! So a miss that brought nothing is remembered with the answer it gave (a
//! refusal or a plain failure), and the next ask costs a lookup instead of a
//! lock and a make — until something the answer rested on moves. What that
//! "something" is, is the point: it must be what the make itself asked, or a
//! miss that could now be made would be answered with the old no.
//!
//! [`Token`] is that: the copy budget's room (copies given back). The key
//! carries the rest — the address, the shape, the format class, and the owner
//! of the memory (`TexKey`'s `epoch`, `crate::tex_epoch`); the caller adds the
//! usage the make was asked for. An answer also lapses after
//! [`Neg::frames`] frames, for the one cause no token of ours names: a device
//! allocation that failed under pressure and can succeed later.
//!
//! The rules are plain std, so their tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::HashMap;
use std::hash::Hash;

/// What a miss that brought nothing rested on, besides the key it was for.
///
/// The key says which texture was asked for, down to the owner of the memory
/// it names; this says what was true about the machine when the make failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    /// Copies given back to the copy budget since the run started. A refusal
    /// is lifted by a copy leaving the cache and by nothing else, so a moved
    /// token is a miss worth asking again (`crate::metal::texture`'s
    /// `room`).
    pub(crate) room: u64,
}

/// A miss that brought nothing, and what has to move for it to be asked again.
#[derive(Clone, Copy, Debug)]
struct Entry {
    token: Token,
    /// Whether the make was refused at the copy budget rather than unable to
    /// make the texture at all. The slot a caller keeps records
    /// `StandIn::Refused` for one and `StandIn::MakeFailed` for the other, so
    /// a cached miss must answer with the same one.
    refused: bool,
    /// The first frame it no longer answers for.
    until: u64,
}

/// One key's answer, with the key beside it: the bucket is a fingerprint the
/// caller works out, so the same key is hashed once for the copy cache and once
/// cheaply for this, and a fingerprint that two keys share costs a bucket and
/// not a wrong answer (the key itself is compared).
#[derive(Clone, Copy, Debug)]
struct Held<K> {
    key: K,
    entry: Entry,
}

/// The misses that brought nothing, by fingerprint.
pub(crate) struct Neg<K> {
    entries: HashMap<u64, Held<K>>,
    /// Keys it holds an answer for, past which the lapsed ones are dropped.
    cap: usize,
}

impl<K: Eq + Hash + Copy> Neg<K> {
    /// An empty one holding up to `cap` answers.
    pub(crate) fn new(cap: usize) -> Neg<K> {
        Neg { entries: HashMap::new(), cap }
    }

    /// What the last miss for `key` (found at `fingerprint`) answered, when
    /// nothing it rested on has moved since: `Some(refused)` is "answer it the
    /// same way, without the lock or the make", and `None` is "this is a miss,
    /// ask `make`".
    pub(crate) fn answered(&self, key: K, fingerprint: u64, token: Token, now: u64) -> Option<bool> {
        let held = self.entries.get(&fingerprint)?;
        (held.key == key && now < held.entry.until && held.entry.token == token)
            .then_some(held.entry.refused)
    }

    /// The make for `key` brought nothing, `refused` if it was the budget that
    /// stopped it: from now, for `frames`, and until `token` moves, the answer
    /// is that same one.
    pub(crate) fn brought_nothing(
        &mut self,
        key: K,
        fingerprint: u64,
        token: Token,
        refused: bool,
        now: u64,
        frames: u64,
    ) {
        if self.entries.len() >= self.cap {
            // The ones that have already lapsed answer nothing: drop them
            // before dropping the ones that do.
            self.entries.retain(|_, held| now < held.entry.until);
            if self.entries.len() >= self.cap {
                self.entries.clear();
            }
        }
        let entry = Entry { token, refused, until: now.saturating_add(frames) };
        self.entries.insert(fingerprint, Held { key, entry });
    }

    /// Forgets `key`: a make for it succeeded, so the old no is not an answer
    /// any more (the copy can leave the cache again later, and a make that
    /// would now work is not the failure this remembered).
    pub(crate) fn answer_stood(&mut self, key: K, fingerprint: u64) {
        if self.entries.get(&fingerprint).is_some_and(|held| held.key == key) {
            self.entries.remove(&fingerprint);
        }
    }

    /// How many answers it holds (a run's line).
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key, the fingerprint the caller works out for it, and the token that
    /// says how many copies have been given back so far.
    type Key = (u64, u64);
    const KEY: Key = (0x1000, 64);

    fn fp(key: Key) -> u64 {
        key.0.rotate_left(17) ^ key.1
    }

    fn token(room: u64) -> Token {
        Token { room }
    }

    /// A miss that brought nothing is answered the same way the next time it
    /// is asked, with nothing between: this is the whole point — the frame
    /// after pays a lookup where it paid a lock and a make.
    #[test]
    fn a_miss_that_brought_nothing_is_answered_again_without_the_make() {
        let mut neg = Neg::new(16);
        assert_eq!(neg.answered(KEY, fp(KEY), token(0), 10), None, "nothing is known before the first ask");
        neg.brought_nothing(KEY, fp(KEY), token(0), false, 10, 30);
        assert_eq!(neg.answered(KEY, fp(KEY), token(0), 10), Some(false), "the same frame answers at once");
        assert_eq!(neg.answered(KEY, fp(KEY), token(0), 39), Some(false), "and up to its last frame");
        assert_eq!(neg.answered(KEY, fp(KEY), token(0), 40), None, "past it, it is a miss again");
        assert_eq!(neg.len(), 1);
    }

    /// A refusal answers as a refusal: the slot a caller keeps is
    /// `StandIn::Refused` for it and `MakeFailed` for a plain failure, and a
    /// cached miss must not turn one into the other.
    #[test]
    fn a_refusal_answers_as_a_refusal_and_a_failure_as_a_failure() {
        let mut neg = Neg::new(16);
        neg.brought_nothing(KEY, fp(KEY), token(3), true, 1, 30);
        assert_eq!(neg.answered(KEY, fp(KEY), token(3), 1), Some(true));
        neg.brought_nothing(KEY, fp(KEY), token(3), false, 1, 30);
        assert_eq!(neg.answered(KEY, fp(KEY), token(3), 1), Some(false), "and it follows the latest ask");
    }

    /// A copy given back to the budget opens room for one that was refused, so
    /// the answer lapses the moment the token moves — the retry is the frame
    /// the room appears, not the end of a timer.
    #[test]
    fn a_copy_given_back_makes_a_refused_miss_ask_again_at_once() {
        let mut neg = Neg::new(16);
        neg.brought_nothing(KEY, fp(KEY), token(7), true, 1, 30);
        assert_eq!(neg.answered(KEY, fp(KEY), token(7), 2), Some(true), "nothing has moved");
        assert_eq!(neg.answered(KEY, fp(KEY), token(8), 2), None, "a copy left the cache: ask again");
        assert_eq!(neg.answered(KEY, fp(KEY), token(6), 2), None, "nor is a token that went back");
    }

    /// The key carries the shape and the owner of the memory, and the caller
    /// puts the usage it was asked for in it, and its own fingerprint: a
    /// different key is a different question, and the old no is not its answer.
    #[test]
    fn another_key_is_answered_on_its_own() {
        let mut neg = Neg::new(16);
        neg.brought_nothing(KEY, fp(KEY), token(0), false, 1, 30);
        assert_eq!(neg.answered((0x2000, 64), fp((0x2000, 64)), token(0), 2), None, "another address");
        assert_eq!(neg.answered((0x1000, 128), fp((0x1000, 128)), token(0), 2), None, "another usage wanted");
        assert_eq!(neg.answered(KEY, fp(KEY), token(0), 2), Some(false), "and the one that was asked still answers");
    }

    /// Two keys whose fingerprints are the same bucket keep their own answers:
    /// the key is compared, so a collision costs a slot and not an answer.
    #[test]
    fn two_keys_in_one_bucket_do_not_answer_each_other() {
        let mut neg = Neg::new(16);
        // The same fingerprint, deliberately.
        let (a, b) = ((0x10u64, 0x20u64), (0x20u64, 0x10u64));
        let one = fp(a);
        neg.brought_nothing(a, one, token(0), true, 1, 30);
        assert_eq!(neg.answered(b, one, token(0), 2), None, "another key in the same bucket is a miss");
        assert_eq!(neg.answered(a, one, token(0), 2), Some(true));
        // And the bucket answers for whoever was asked last.
        neg.brought_nothing(b, one, token(0), false, 2, 30);
        assert_eq!(neg.answered(b, one, token(0), 2), Some(false));
        assert_eq!(neg.answered(a, one, token(0), 2), None, "and the other key's answer went with it");
    }

    /// A make that succeeds takes the old no away: the copy can leave the
    /// cache again later, and a miss then is a miss, not this failure — which
    /// may have been an allocation that would now work.
    #[test]
    fn a_make_that_succeeds_takes_the_old_answer_away() {
        let mut neg = Neg::new(16);
        neg.brought_nothing(KEY, fp(KEY), token(0), false, 1, 30);
        neg.answer_stood(KEY, fp(KEY));
        assert_eq!(neg.answered(KEY, fp(KEY), token(0), 2), None);
        assert_eq!(neg.len(), 0);
        // A key that never asked leaves another key's answer alone.
        neg.brought_nothing(KEY, fp(KEY), token(0), false, 1, 30);
        neg.answer_stood((0x9, 0x9), fp(KEY));
        assert_eq!(neg.answered(KEY, fp(KEY), token(0), 2), Some(false));
    }

    /// It holds a bounded number of answers: past the cap the lapsed ones go
    /// first, and if every one of them still answers, all of them go — a miss
    /// answered by nothing is this module doing nothing, not a wrong answer.
    /// Either way it never holds more than the cap.
    #[test]
    fn it_holds_a_bounded_number_of_answers() {
        let mut neg = Neg::new(4);
        for key in 0..4u64 {
            let key = (key, 0);
            neg.brought_nothing(key, fp(key), token(0), false, 1, 30);
        }
        assert_eq!(neg.len(), 4);
        // Ten frames on the four have lapsed: they are dropped and the new one
        // answers, instead of it being turned away.
        let new = (9u64, 0u64);
        neg.brought_nothing(new, fp(new), token(0), false, 11, 30);
        assert_eq!(neg.len(), 1, "the lapsed ones made room");
        assert_eq!(neg.answered(new, fp(new), token(0), 11), Some(false));
        // With every answer still live, the map is dropped rather than grown
        // past the cap.
        for key in 20..24u64 {
            let key = (key, 0);
            neg.brought_nothing(key, fp(key), token(0), false, 11, 30);
            assert!(neg.len() <= 4, "the cap holds");
        }
        assert_eq!(neg.len(), 1, "a full map of live answers is dropped, not overrun");
        let last = (23u64, 0u64);
        assert_eq!(neg.answered(last, fp(last), token(0), 11), Some(false), "and the last ask answers");
    }

    /// The answers are the old path's, reached without the make: over two
    /// thousand asks of random keys and tokens, what the cache answers is what
    /// the last miss for that key answered, and only while nothing has moved.
    /// Nothing here ever answers a key that has not asked and failed, or a
    /// token or a frame it did not ask with.
    #[test]
    fn an_answer_is_only_ever_the_last_failure_for_that_key_and_nothing_since() {
        let mut neg = Neg::new(64);
        // The old path's account: the last failure per key, and what it rested
        // on.
        let mut last: HashMap<Key, (Token, bool, u64)> = HashMap::new();
        let mut now = 0u64;
        let mut room = 0u64;
        for round in 0..2_000u64 {
            now += round % 3;
            room += u64::from(round % 7 == 0);
            let key = (round % 11 * 0x1000, 1 + round % 3);
            let token = token(room);
            let answered = neg.answered(key, fp(key), token, now);
            let wanted = last
                .get(&key)
                .and_then(|&(rested, refused, until)| (rested == token && now < until).then_some(refused));
            assert_eq!(answered, wanted, "round {round}, key {key:?}");
            if round % 4 == 0 {
                let refused = round % 8 == 0;
                neg.brought_nothing(key, fp(key), token, refused, now, 30);
                last.insert(key, (token, refused, now + 30));
            }
            if round % 13 == 0 {
                neg.answer_stood(key, fp(key));
                last.remove(&key);
            }
        }
    }
}
