"""原生复制生产者的命令边界、stdin 授权门和凭据泄漏回归。"""
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import devex_clone_post_process as process
from restore_build import file_digest
from workspace_directory import WorkspaceDirectory


class NativeProducerTests(unittest.TestCase):
    def setUp(self):
        self.root = next(
            path for path in Path(__file__).resolve().parents
            if (path / "Cargo.toml").is_file()
        )
        from rate_limit_tool import tool_binding, verified_tool
        selected = tool_binding()
        self.assertIsNotNone(selected, "必须显式绑定本次编译的原生工具")
        with verified_tool(selected) as tool:
            self.tool = Path(tool)
            self.binding = {key: selected[key] for key in ("path", "sha256")}

    def test_missing_coordinator_binding_rejects_without_spawning_a_process(self):
        with (
            patch("rate_limit_tool.tool_binding", return_value=None),
            patch.object(process, "_TEST_TOOL", self.binding, create=True),
            patch.object(process.subprocess, "run") as spawn,
        ):
            with self.assertRaisesRegex(ValueError, "缺少当前 xtask 工具绑定"):
                process._native({}, "command")
            spawn.assert_not_called()

    def test_existing_native_command_uses_explicit_public_configuration_binding(self):
        with WorkspaceDirectory(
            dir=self.root / ".local-tests/tmp", prefix="post-existing-command-"
        ) as temporary:
            directory = Path(temporary).resolve()
            output = directory / "post-copy/attempt-0001"
            output.mkdir(parents=True)
            configuration = output / "existing-configuration.json"
            configuration.write_text("{}\n", encoding="utf-8")
            request = {
                "reference_plan": {"path": str(directory / "plan.json")},
                "dataset": {"path": str(directory / "dataset.json")},
            }
            command = process.producer_command(
                self.root,
                request,
                directory,
                1,
                "existing",
                output,
                tool_override=self.binding,
                configuration=configuration,
            )
            self.assertEqual(command[1], "__recovery-existing-clone")
            self.assertEqual(
                command[command.index("--configuration") + 1], str(configuration)
            )
            serialized = json.dumps(command, ensure_ascii=False)
            for secret in ("admin_password", "access_key", "secret_key", "session_token"):
                self.assertNotIn(secret, serialized)

    def request(self, plan):
        return {
            "identity_tool": self.binding,
            "identity_plan": {
                "path": str(plan),
                "sha256": file_digest(plan)["sha256"],
            },
            "identity_state": str(plan.parent / "identities"),
        }

    def test_native_commands_share_one_xtask_and_expected_private_operations(self):
        with WorkspaceDirectory(
            dir=self.root / ".local-tests/tmp", prefix="native-producer-command-"
        ) as temporary:
            directory = Path(temporary).resolve()
            plan = directory / "plan.json"
            plan.write_text("{}\n", encoding="utf-8")
            request = self.request(plan)
            output = directory / "seed-runtime/attempt-0001"
            output.mkdir(parents=True)
            commands = {
                kind: process.producer_command(
                    self.root, request, directory, 1, kind, output
                )
                for kind in (
                    "identity-apply",
                    "department-plan",
                    "department-apply",
                    "department-reconcile",
                    "department-verify",
                )
            }
            self.assertEqual(
                {command[0] for command in commands.values()}, {str(self.tool)}
            )
            self.assertEqual(commands["identity-apply"][1], "__identity-producer")
            for kind, command in commands.items():
                if not kind.startswith("identity-"):
                    self.assertEqual(command[1], "__identity-bridge")

        run = self.root / "run"
        output = self.root / "output"
        plan = {"path": str(self.root / "plan.json"), "sha256": "a" * 64}
        request = {"identity_tool": self.binding, "identity_plan": plan}
        for mode in ("plan", "apply", "reconcile"):
            kind = "quota-" + mode
            with self.subTest(kind=kind):
                self.assertEqual(
                    process.KINDS[kind], "xtask/src/data/performance_identities/clone_bridge.rs"
                )
                self.assertEqual(process.PHASES[kind], ("seed-runtime", {"quotas-" + mode}))
                command = process.producer_command(self.root, request, run, 4, kind, output)
                self.assertEqual(command, [
                    str(self.tool), "__identity-bridge", "--run-dir", str(run),
                    "--attempt", "4", "--quota-mode", mode,
                    "--identity-plan", plan["path"], "--identity-plan-sha256", "a" * 64,
                ])
        with self.subTest(kind="arbitrary-http"), self.assertRaises(ValueError):
            process.producer_command(self.root, request, run, 4, "arbitrary-http", output)


if __name__ == "__main__":
    unittest.main()
