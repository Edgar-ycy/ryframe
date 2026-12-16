"""同进程语义结果复用的失败关闭检查；不执行真实资源命令。"""
from pathlib import Path
import shutil
import unittest
from workspace_directory import WorkspaceDirectory
from unittest.mock import patch

import devex_clone as clone
import test_devex_clone_transfer as fixtures
from devex_clone_transfer import TransferSteps


class PlanReuseTests(unittest.TestCase):
    def setUp(self):
        self.case = fixtures.TransferTests()
        self.addCleanup(lambda: self.assertTrue(self.case.doCleanups(), "离线夹具清理失败"))
        self.case.setUp()
        self.backend, self.path = self.case.backend, self.case.plan_file

    def issue(self):
        return clone.verify_plan_result(self.backend, str(self.path))

    def engine(self, token):
        return TransferSteps(self.backend, self.path, self.case.tools, self.case.ledger,
                             self.case.guard, verified_plan=token)

    def test_full_verification_then_constructor_semantically_parses_exactly_once(self):
        with patch.object(clone, "create_plan", wraps=clone.create_plan) as parse:
            token = self.issue()
            with self.case.open():
                engine = self.engine(token)
                self.assertEqual(engine.plan, token.plan)
            self.assertEqual(parse.call_count, 1)
        self.assertEqual(self.case.writes(), [])

    def test_plan_write_then_constructor_semantically_parses_exactly_once(self):
        output = self.backend / ".local-tests/written-plan.json"
        with patch.object(clone, "create_plan", wraps=clone.create_plan) as parse:
            token = clone.write_plan_result(self.backend, str(self.backend / ".local-tests/input.json"), str(output))
            self.path = output
            with self.case.open():
                self.engine(token)
            self.assertEqual(parse.call_count, 1)

    def test_independent_constructor_still_fully_validates_and_rejects_bad_payload(self):
        with patch.object(clone, "create_plan", wraps=clone.create_plan) as parse:
            with self.case.open():
                self.engine(None)
            self.assertEqual(parse.call_count, 1)
        (self.case.fixture.root / "file.bin").write_bytes(b"evil")
        with self.assertRaisesRegex(ValueError, "变化"):
            clone.verify_plan(self.backend, str(self.path))

    def test_other_backend_identical_plan_file_and_different_token_are_rejected(self):
        token = self.issue()
        sibling = self.backend / ".local-tests/another-plan.json"
        shutil.copyfile(self.path, sibling)
        with self.assertRaisesRegex(ValueError, "不属于"):
            clone.reuse_plan(self.backend, str(sibling), token)
        with WorkspaceDirectory(dir=self.backend.parent) as other:
            other = Path(other)
            (other / ".local-tests").mkdir()
            path = other / ".local-tests/plan.json"
            shutil.copyfile(self.path, path)
            with self.assertRaisesRegex(ValueError, "不属于"):
                clone.reuse_plan(other, str(path), token)
        second = clone.verify_plan_result(self.backend, str(sibling))
        with self.assertRaisesRegex(ValueError, "不属于"):
            clone.reuse_plan(self.backend, str(self.path), second)

    def test_reuse_rejects_plan_input_catalog_evidence_and_payload_changes(self):
        token = self.issue()
        baseline = clone.reuse_plan(self.backend, str(self.path), token)
        for path in (self.path, self.backend / ".local-tests/input.json"):
            with self.subTest(file=path.name):
                original = path.read_bytes()
                try:
                    path.write_bytes(original + b" ")
                    with self.assertRaisesRegex(ValueError, "完整输入文件变化"):
                        clone.reuse_plan(self.backend, str(self.path), token)
                finally:
                    path.write_bytes(original)
        self.assertEqual(clone.reuse_plan(self.backend, str(self.path), token), baseline)

        for relative in clone.CATALOG_INPUTS:
            with self.subTest(path=relative):
                path = self.backend / relative
                original = path.read_bytes()
                try:
                    path.write_bytes(original + b"\n// changed\n")
                    with self.assertRaisesRegex(ValueError, "源码策略"):
                        clone.reuse_plan(self.backend, str(self.path), token)
                finally:
                    path.write_bytes(original)
        self.assertEqual(clone.reuse_plan(self.backend, str(self.path), token), baseline)

        files = [*self.case.fixture.value["evidence"].values(),
                 *[item["artifact"] for item in self.case.fixture.value["databases"]],
                 self.case.fixture.value["objects"][-1]["entries"][0]["artifact"]]
        for binding in files:
            path = self.case.fixture.root / binding["file"]
            with self.subTest(file=path.name):
                original = path.read_bytes()
                try:
                    path.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
                    with self.assertRaisesRegex(ValueError, "变化"):
                        clone.reuse_plan(self.backend, str(self.path), token)
                finally:
                    path.write_bytes(original)
        self.assertEqual(clone.reuse_plan(self.backend, str(self.path), token), baseline)

    def test_tool_source_content_and_file_set_are_bound_without_rewriting_real_tools(self):
        # 使用额外隔离目录模拟当前加载模型位置，不改实际候选或主源码。
        root = self.backend / ".local-tests/policy"
        root.mkdir()
        module = root / "devex_clone_model.py"
        module.write_text("# policy fixture\n", encoding="utf-8")
        with patch.object(clone.devex_clone_model, "__file__", str(module)):
            token = self.issue()
            original = module.read_bytes()
            module.write_bytes(original.replace(b"fixture", b"changed"))
            with self.assertRaisesRegex(ValueError, "源码策略"):
                clone.reuse_plan(self.backend, str(self.path), token)
            module.write_bytes(original)
            helper = root / "new_helper.py"
            helper.write_text("# new policy input\n")
            with self.assertRaisesRegex(ValueError, "源码策略"):
                clone.reuse_plan(self.backend, str(self.path), token)
            helper.unlink()
            module.unlink()
            with self.assertRaises((ValueError, OSError)):
                clone.reuse_plan(self.backend, str(self.path), token)

    def test_payload_mutation_after_constructor_and_immediately_before_write_prevents_put(self):
        token = self.issue()
        item = self.case.plan["objects"][0]
        payload = self.case.fixture.root / item["artifact"]["file"]
        for timing in ("after-constructor", "write-check"):
            with self.subTest(timing=timing):
                self.case.ledger_dir = self.case.work / timing
                payload.write_bytes(b"data")
                with self.case.open():
                    engine = self.engine(token)
                    if timing == "after-constructor":
                        payload.write_bytes(b"evil")
                    else:
                        original = engine._check
                        calls = 0

                        def changed(step=None):
                            nonlocal calls
                            original(step)
                            calls += 1
                            if calls == 2:
                                payload.write_bytes(b"evil")

                        engine._check = changed
                    with self.assertRaisesRegex(ValueError, "变化"):
                        engine.apply_object(item["bucket"], item["target_key"])
                self.assertEqual(self.case.writes(), [])
        payload.write_bytes(b"data")

    def test_external_tools_and_live_generation_remain_checked_after_reuse(self):
        token = self.issue()
        with self.case.open():
            engine = self.engine(token)
            self.case.tools.plan["target"]["scope_id"] = "unexpected-target"
            with self.assertRaisesRegex(ValueError, "绑定变化"):
                engine.apply_database(self.case.plan["databases"][0]["key"])
        self.assertEqual(self.case.writes(), [])


if __name__ == "__main__":
    unittest.main()
