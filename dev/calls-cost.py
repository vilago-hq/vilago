#!/usr/bin/env python3
"""List-price estimate for GPT-Live. Run dev/calls-cost.py <install>/calls-usage.jsonl
or pipe lines to dev/calls-cost.py -. Compare with the vendor dashboard. The camera
clock measures sharing. Estimates use standard short-context rates. Separate paid
tools, explicit cache writes and Realtime billing are excluded.
"""
import argparse
from collections import Counter
import json
import math
from pathlib import Path


def estimate(row, prices):
    if not isinstance(row, dict):
        raise ValueError
    if row.get("model") == "gpt-realtime-2.1":
        return "realtime"
    if row["unconfirmed"] is True:
        return "unconfirmed"
    if row["unconfirmed"] is not False or row["incomplete"] is not False:
        return "incomplete"

    seconds, video = row["voice_seconds"], row["video_seconds"]
    if not all(type(n) in (int, float) and math.isfinite(n) and n >= 0
               for n in (seconds, video)) or seconds == 0:
        raise ValueError
    inputs, cached, outputs, responses = (row[key] for key in
        ("input_tokens", "cached_tokens", "output_tokens", "responses"))
    if (not all(type(n) is int and 0 <= n < 2**64
                for n in (inputs, cached, outputs, responses))
            or cached > inputs or (not responses and (inputs or outputs))):
        raise ValueError

    voice = prices["usd_per_minute"].get(row["model"])
    backend = prices["usd_per_million_tokens"].get(row["backend_model"])
    if not voice or not backend:
        return "unpriced"
    tokens = ((inputs - cached) * backend["input"] + cached * backend["cached_input"]
              + outputs * backend["output"]) / 1_000_000
    return (seconds, video, seconds * voice["audio"] / 60,
            video * voice["additional_video"] / 60, tokens)


def report(lines, prices):
    groups = {"audio": Counter(), "video": Counter()}
    skipped = Counter()
    for line in lines:
        try:
            result = estimate(json.loads(line), prices)
        except (KeyError, TypeError, ValueError, OverflowError):
            skipped["invalid"] += 1
            continue
        if isinstance(result, str):
            skipped[result] += 1
            continue
        seconds, video, voice, camera, tokens = result
        groups["video" if video else "audio"].update(
            calls=1, seconds=seconds, video=video, voice=voice, camera=camera, tokens=tokens)

    print("Estimated USD at list prices as of", prices["as_of"])
    print("group calls voice_s video_s voice_usd video_usd backend_usd total_usd usd/min")
    for group, g in groups.items():
        if g["calls"]:
            total = g["voice"] + g["camera"] + g["tokens"]
            print(f"{group} {g['calls']} {g['seconds']:.3f} {g['video']:.3f} "
                  f"{g['voice']:.6f} {g['camera']:.6f} {g['tokens']:.6f} "
                  f"{total:.6f} {total * 60 / g['seconds']:.6f}")
    print("skipped", sum(skipped.values()), *(f"{k} {n}" for k, n in sorted(skipped.items())))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("usage", type=argparse.FileType("rb"))
    parser.add_argument("--prices", type=Path, default=Path(__file__).with_name("calls-prices.json"))
    args = parser.parse_args()
    report(args.usage, json.loads(args.prices.read_text()))
