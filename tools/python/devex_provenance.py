"""核验已有消费者所需的构建来源及工作树指纹。"""

from __future__ import annotations

import re
from pathlib import Path

from restore_build import source_snapshot
from source_fingerprints import build_source, checked_source, reusable_artifact_source
from source_inventory import worktree_fingerprint


def verify_source(root: Path, receipt: dict, fingerprint: str) -> dict:
    original = reusable_artifact_source(root, receipt)
    if original is not None:
        if original["worktree_fingerprint"] != fingerprint:
            raise ValueError("请求没有绑定构建时的完整工作区指纹")
        return original["snapshot"]
    current = checked_source(root)
    source = current["snapshot"] if current is not None else source_snapshot(root)
    actual = (
        current["worktree_fingerprint"]
        if current is not None
        else worktree_fingerprint(root, source["head"])
    )
    expected = build_source(receipt)["snapshot"]
    if (
        expected != source
        or type(source.get("clean")) is not bool
        or not re.fullmatch(r"[a-f0-9]{40}", source["head"])
        or actual != fingerprint
    ):
        raise ValueError("实际源码与本侧精确构建快照或 DevEx 指纹不一致")
    return source
