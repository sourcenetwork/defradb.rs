#!/usr/bin/env python3
"""kache-promote.py against an in-memory bucket; needs nothing but Python."""
import datetime
import importlib.util
from pathlib import Path
import sys
import unittest

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("kache_promote", Path(__file__).with_name("kache-promote.py"))
promote = importlib.util.module_from_spec(spec)
spec.loader.exec_module(promote)

BUCKET = "bucket"
APPROVED = datetime.datetime(2026, 12, 14, 21, 40, tzinfo=datetime.timezone.utc)
BEFORE = APPROVED - datetime.timedelta(minutes=30)
AFTER = APPROVED + datetime.timedelta(minutes=5)
PR = "ci/kache-pr/7/v3"


class Bucket:
    """The calls kache-promote.py makes, over a dict of key -> (uploaded, size)."""

    def __init__(self, objects):
        self.objects = dict(objects)
        self.copies = []

    def get_paginator(self, name):
        assert name == "list_objects_v2"
        return self

    def paginate(self, Bucket, Prefix):
        assert Bucket == BUCKET
        yield {"Contents": [
            {"Key": key, "LastModified": uploaded, "Size": size}
            for key, (uploaded, size) in sorted(self.objects.items())
            if key.startswith(Prefix)
        ]}

    def list_objects_v2(self, Bucket, Prefix, MaxKeys):
        (page,) = self.paginate(Bucket, Prefix)
        return {"KeyCount": len(page["Contents"][:MaxKeys])}

    def copy_object(self, Bucket, Key, CopySource):
        self.copies.append((CopySource["Key"], Key))
        self.objects[Key] = self.objects[CopySource["Key"]]


def entry(root, crate, key, uploaded, pack=1000):
    return {
        f"{root}/packs/{crate}/{key}.tar.zst": (uploaded, pack),
        f"{root}/manifests/{crate}/{key}.json": (uploaded, 300),
    }


class Promote(unittest.TestCase):
    def test_copies_only_what_the_approved_head_built_and_the_shared_prefix_lacks(self):
        bucket = Bucket({
            **entry(PR, "db", "fresh", AFTER, pack=2**30),
            **entry(PR, "db", "earlier-push", BEFORE),
            **entry(PR, "http", "already-shared", AFTER),
            **entry(promote.SHARED, "http", "already-shared", BEFORE),
            **entry(promote.SHARED, "db", "another-key", BEFORE),
            f"{PR}/predictions/unit.json": (AFTER, 300),
        })
        result = promote.promote(bucket, BUCKET, 7, APPROVED, dry_run=False)
        self.assertEqual(bucket.copies, [
            (f"{PR}/packs/db/fresh.tar.zst", "ci/kache/v3/packs/db/fresh.tar.zst"),
            (f"{PR}/manifests/db/fresh.json", "ci/kache/v3/manifests/db/fresh.json"),
        ])
        self.assertEqual(
            {k: result[k] for k in ("built", "stale", "shared", "copied", "bytes")},
            {"built": 3, "stale": 1, "shared": 1, "copied": 1, "bytes": 2**30},
        )

    def test_an_entry_with_either_object_from_before_approval_or_missing_stays_behind(self):
        objects = {}
        for kind, suffix in promote.OBJECTS:
            objects.update(entry(PR, "db", f"{kind}-before", AFTER))
            objects[f"{PR}/{kind}/db/{kind}-before{suffix}"] = (BEFORE, 1000)
            objects.update(entry(PR, "db", f"no-{kind}", AFTER))
            del objects[f"{PR}/{kind}/db/no-{kind}{suffix}"]
        bucket = Bucket(objects)
        result = promote.promote(bucket, BUCKET, 7, APPROVED, dry_run=False)
        self.assertEqual(bucket.copies, [])
        self.assertEqual(result["stale"], 4)

    def test_a_dry_run_copies_nothing(self):
        bucket = Bucket(entry(PR, "db", "fresh", AFTER))
        result = promote.promote(bucket, BUCKET, 7, APPROVED, dry_run=True)
        self.assertEqual(bucket.copies, [])
        self.assertEqual(result["copied"], 1)


if __name__ == "__main__":
    unittest.main()
