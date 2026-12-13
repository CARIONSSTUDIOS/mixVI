import datetime
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from playbook import measure
from bounded import wired_mib

LOG = """commit abc
dirty_files 0
macos 26 (build)
chip Apple M4
switches:
mix_metal: binary archives read-only (2 shards)
resolution: render scale 0.666667 asked: 854x480 render and largest render size
2026-12-05T12:00:00.000000Z  INFO gameinput: GameInputCreate
2026-12-05T12:00:05.100000Z  INFO metal frame summary frame=100 gpu_busy_ms=20.0 encode_ms=4.0 gpu_errors=0 pipeline_wait_ms=0.0 pipeline_wait_frame_ms=0.0 drawable=1280x720
2026-12-05T12:00:05.101000Z  INFO metal present intervals frame=100 samples=100
2026-12-05T12:00:05.102000Z  INFO metal present samples frame=100 present_samples_us=""" + ",".join(["50000"] * 100)


class Playbook(unittest.TestCase):
    def test_page_sizes(self):
        for size, want in [(4096, 4), (16384, 16)]:
            self.assertEqual(wired_mib(f"(page size of {size} bytes)\nPages wired down:  1024."), want)
        self.assertIsNone(wired_mib("Pages wired down: 1024."))

    def test_window(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "game.log"
            anchor = datetime.datetime.fromisoformat("2026-12-05T12:00:00+00:00").timestamp()
            samples = path.with_name("wired.tsv")
            samples.write_text(f"unix_s\twired_mib\n{anchor}\t999\n{anchor+2}\t500\n{anchor+6}\t888\n")
            path.write_text(LOG)
            identity, result = measure(path, 1)
            self.assertEqual(identity[-2:], ("854x480", "1280x720"))
            self.assertEqual(result["frame_p99_ms"], 50)
            self.assertEqual(result["system_wired_peak_mib"], 500)
            for old, new in [
                ("gpu_errors=0", "gpu_errors=1"),
                ("pipeline_wait_ms=0.0", "pipeline_wait_ms=0.1"),
                ("pipeline_wait_frame_ms", "absent"),
                ("50000", "10000"),
                ("samples=100", "samples=99"),
                ("gpu_busy_ms=20.0", "gpu_busy_ms=0"),
                ("2 shards", "0 shards"),
                ("dirty_files 0", "dirty_files 1"),
            ]:
                path.write_text(LOG.replace(old, new))
                with self.assertRaises(ValueError, msg=old):
                    measure(path, 1)


if __name__ == "__main__":
    unittest.main()
