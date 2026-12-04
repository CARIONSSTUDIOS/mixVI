//! Opt-in wall time of submitted DirectStorage commands under Wine.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::{HRESULT, Job, MEMORY_SOURCE, Request, SUPPORTED_OPTIONS, source_name};

struct Settings {
    threshold: Duration,
    files: Vec<String>,
}

fn settings() -> Option<&'static Settings> {
    static SETTINGS: OnceLock<Option<Settings>> = OnceLock::new();
    SETTINGS
        .get_or_init(|| {
            let ms = std::env::var("VICTORY_DSTORAGE_TRACE_TIMING_MS")
                .ok()?
                .parse()
                .ok()?;
            if ms == 0 {
                return None;
            }
            let files = std::env::var("VICTORY_DSTORAGE_TRACE_TIMING_FILE").unwrap_or_default();
            let files = files
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect();
            Some(Settings {
                threshold: Duration::from_millis(ms),
                files,
            })
        })
        .as_ref()
}

#[derive(Clone, Copy)]
pub(super) struct Timing {
    enqueued: Instant,
    submitted: Instant,
}

impl Timing {
    pub(super) fn read(request: &Request) -> Option<Self> {
        let settings = settings()?;
        if request.options & (MEMORY_SOURCE | !SUPPORTED_OPTIONS) != 0 || request.source.is_null() {
            return None;
        }
        let path = source_name(request);
        let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
        (settings.files.is_empty()
            || settings
                .files
                .iter()
                .any(|file| file.eq_ignore_ascii_case(name)))
        .then(Self::now)
    }

    pub(super) fn status() -> Option<Self> {
        settings().map(|_| Self::now())
    }

    fn now() -> Self {
        let now = Instant::now();
        Self {
            enqueued: now,
            submitted: now,
        }
    }

    pub(super) fn mark_submitted(&mut self) {
        self.submitted = Instant::now();
    }
}

#[derive(Clone, Copy)]
pub(super) struct FileTiming {
    pub(super) elapsed: Duration,
    pub(super) cached: bool,
}

pub(super) fn read_finished(
    job: &Job,
    started: Instant,
    finished: Instant,
    file: Option<FileTiming>,
    result: Result<(), HRESULT>,
) {
    let Some(timing) = job.timing else { return };
    if result.is_ok()
        && settings().is_none_or(|settings| finished - timing.enqueued < settings.threshold)
    {
        return;
    }
    tracing::info!(queue = job.lane, seq = job.seq, path = %source_name(&job.request),
        offset = job.request.offset, bytes = job.request.source_size, options = format_args!("{:#x}", job.request.options),
        enqueue_to_submit_us = (timing.submitted - timing.enqueued).as_micros() as u64,
        submit_to_start_us = (started - timing.submitted).as_micros() as u64,
        read_us = file.map(|file| file.elapsed.as_micros() as u64), cached = file.map(|file| file.cached),
        work_us = (finished - started).as_micros() as u64, ok = result.is_ok(), "dstorage: timed request");
}

pub(super) fn status_published(queue: u64, seq: u64, previous: Option<u64>, timing: Timing) {
    let now = Instant::now();
    if settings().is_none_or(|settings| now - timing.enqueued < settings.threshold) {
        return;
    }
    tracing::info!(
        queue,
        seq,
        ?previous,
        enqueue_to_submit_us = (timing.submitted - timing.enqueued).as_micros() as u64,
        submit_to_publish_us = (now - timing.submitted).as_micros() as u64,
        "dstorage: timed status publication"
    );
}
