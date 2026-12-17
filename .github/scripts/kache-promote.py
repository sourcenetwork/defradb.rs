#!/usr/bin/env python3
"""Shares what a queued pull request's CI built with the merge queue's kache.

A pull request's run writes the crates it compiles to ci/kache-pr/<N>; a merge
queue run reads and writes only ci/kache, the prefix the trusted runs share.
Without this, a queue entry compiles again everything its pull request's run
had just built (#4297). Run at the start of a queue entry, it copies those
entries into the shared prefix, server-side, so the build jobs restore them.

An entry is copied only when the shared prefix lacks it and both its pack and
its manifest were uploaded at or after SINCE, the moment a maintainer approved
a run of the queued head: nothing an earlier push built reaches the shared
prefix. Input-set predictions stay behind: they are keyed by build unit, not by
content, and the pull request's would replace main's.

Usage: kache-promote.py BUCKET REGION PR SINCE [--dry-run]
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import datetime
import os
import time

SHARED = "ci/kache/v3"
OBJECTS = (("packs", ".tar.zst"), ("manifests", ".json"))
WORKERS = 64


def pull_request_root(number: int) -> str:
    return f"ci/kache-pr/{number}/v3"


def list_objects(s3, bucket: str, prefix: str):
    for page in s3.get_paginator("list_objects_v2").paginate(Bucket=bucket, Prefix=prefix):
        yield from page.get("Contents", [])


def list_entries(s3, bucket: str, root: str) -> dict:
    """Each entry under root, by (crate, cache key): {kind: (uploaded, size)}."""
    entries: dict = {}
    for kind, suffix in OBJECTS:
        prefix = f"{root}/{kind}/"
        for obj in list_objects(s3, bucket, prefix):
            crate, _, name = obj["Key"][len(prefix):].partition("/")
            if name.endswith(suffix):
                key = name[: -len(suffix)]
                entries.setdefault((crate, key), {})[kind] = (obj["LastModified"], obj["Size"])
    return entries


def built_since(entries: dict, since: datetime.datetime) -> list:
    """The entries whose pack and manifest were both uploaded at or after since."""
    return sorted(
        entry
        for entry, objects in entries.items()
        if len(objects) == len(OBJECTS) and all(uploaded >= since for uploaded, _ in objects.values())
    )


def is_shared(s3, bucket: str, entry: tuple) -> bool:
    crate, key = entry
    listed = s3.list_objects_v2(Bucket=bucket, Prefix=f"{SHARED}/manifests/{crate}/{key}.json", MaxKeys=1)
    return listed["KeyCount"] > 0


def copy_entry(s3, bucket: str, root: str, entry: tuple) -> None:
    crate, key = entry
    # The pack first, so a reader that finds the manifest also finds its pack.
    for kind, suffix in OBJECTS:
        name = f"{kind}/{crate}/{key}{suffix}"
        s3.copy_object(Bucket=bucket, Key=f"{SHARED}/{name}", CopySource={"Bucket": bucket, "Key": f"{root}/{name}"})


def promote(s3, bucket: str, number: int, since: datetime.datetime, dry_run: bool) -> dict:
    root = pull_request_root(number)
    entries = list_entries(s3, bucket, root)
    fresh = built_since(entries, since)
    with ThreadPoolExecutor(WORKERS) as pool:
        shared = list(pool.map(lambda entry: is_shared(s3, bucket, entry), fresh))
        missing = [entry for entry, held in zip(fresh, shared) if not held]
        started = time.monotonic()
        if not dry_run:
            list(pool.map(lambda entry: copy_entry(s3, bucket, root, entry), missing))
    return {
        "built": len(entries),
        "stale": len(entries) - len(fresh),
        "shared": len(fresh) - len(missing),
        "copied": len(missing),
        "bytes": sum(entries[entry]["packs"][1] for entry in missing),
        "seconds": time.monotonic() - started,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bucket")
    parser.add_argument("region")
    parser.add_argument("pr", type=int)
    parser.add_argument("since", help="ISO 8601 time; older uploads stay behind")
    parser.add_argument("--dry-run", action="store_true", help="report what would be copied")
    args = parser.parse_args()

    import boto3
    from botocore.config import Config

    s3 = boto3.client(
        "s3",
        region_name=args.region,
        config=Config(max_pool_connections=WORKERS, retries={"mode": "standard", "max_attempts": 5}),
    )
    since = datetime.datetime.fromisoformat(args.since.replace("Z", "+00:00"))
    result = promote(s3, args.bucket, args.pr, since, args.dry_run)
    verb = "Would copy" if args.dry_run else "Copied"
    report = (
        f"#{args.pr} built {result['built']} kache entries: {result['stale']} incomplete or uploaded before {args.since}, "
        f"{result['shared']} already shared. {verb} {result['copied']} "
        f"({result['bytes'] / 2**30:.2f} GiB) in {result['seconds']:.1f} s."
    )
    print(report)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as out:
            out.write(f"{report}\n")


if __name__ == "__main__":
    main()
