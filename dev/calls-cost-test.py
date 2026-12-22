#!/usr/bin/env python3
"""Run with python3 dev/calls-cost-test.py. Only synthetic counts go to the report."""
import json
from pathlib import Path
import subprocess
import sys
import unittest


def call(**fields):
    return json.dumps(dict({
        "model": "gpt-live-1.2", "backend_model": "gpt-6-luna",
        "voice_seconds": 60, "video_seconds": 0, "unconfirmed": False,
        "responses": 0, "input_tokens": 0, "cached_tokens": 0, "output_tokens": 0,
        "incomplete": False,
    }, **fields))


def report(*lines):
    result = subprocess.run(
        [sys.executable, Path(__file__).with_name("calls-cost.py"), "-"],
        input="\n".join(lines), capture_output=True, text=True, check=True, timeout=5,
    )
    assert "private" not in result.stdout + result.stderr
    return result.stdout


class Cost(unittest.TestCase):
    def test_dollars_per_minute_weights_time_and_counts_cached_inputs_once(self):
        # Luna backend = .008 + .0002 + .005. Four minutes in all.
        out = report(call(responses=1, input_tokens=100000, cached_tokens=20000,
                          output_tokens=10000), call(voice_seconds=180))
        self.assertIn("audio 2 240.000 0.000 0.200000 0.000000 0.013200 0.213200 0.053300", out)

    def test_camera_only_adds_the_shared_time_and_sol_has_its_own_rate(self):
        out = report(call(voice_seconds=120, video_seconds=60, backend_model="gpt-6-sol",
                          responses=1, input_tokens=1000, cached_tokens=100, output_tokens=20),
                     call(voice_seconds=600))
        self.assertIn("video 1 120.000 60.000 0.100000 0.020000 0.002020 0.122020 0.061010", out)
        self.assertIn("audio 1 600.000 0.000 0.500000 0.000000 0.000000 0.500000 0.050000", out)

    def test_never_silently_price_missing_usage_or_echo_input(self):
        out = report(call(unconfirmed=True), call(model=None), call(incomplete=True),
                     call(voice_seconds=0), "private", call(backend_model="private"),
                     call(cached_tokens=1), call(model="gpt-realtime-2.1"),
                     call(voice_seconds=float("nan")), call(output_tokens=-1))
        self.assertIn("skipped 10", out)
        self.assertIn("unconfirmed 1", out)
        self.assertIn("realtime 1", out)
        self.assertNotIn("0.000000", out)


if __name__ == "__main__":
    unittest.main()
