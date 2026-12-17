"""配额 DTO、身份前置检查和清理失败；不访问服务。"""
import copy
import json
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch, Mock

import devex_clone_quota as quota
import devex_clone_quota_model as model
import devex_clone_seed_runtime as runtime
from devex_clone_run_state import binding
from restore_reference_plan import plan_hash
import test_devex_clone_seed as fixtures


class FakeBridge:
    def __init__(self, targets):
        self.rows = {}
        self.clock = 0
        for target in targets:
            self.rows[target["tenant_id"]] = {"tenant_id": target["tenant_id"], "status": "enabled", "name": "原租户",
                "domain": None, "expire_at": None, "max_users": 20,
                "max_roles": 10, "max_storage_mb": 1024, "max_requests_per_min": 1000}

    def usage(self, tenant):
        self.clock += 1
        row = self.rows[tenant]
        return {"tenant_id": tenant, "calculated_at": str(self.clock), "users": {"used": 2, "limit": row["max_users"]},
                "roles": {"used": 2, "limit": row["max_roles"]}, "request_window": {"current": self.clock}}

    def call(self, operation, **values):
        tenant = values.get("tenant_id")
        if operation == "get":
            return {"code": 200, "message": "成功", "data": {**copy.deepcopy(self.rows[tenant]),
                "usage": self.usage(tenant), "expiration_status": "never", "capacity_status": "normal"}}
        if operation == "usage":
            return {"code": 200, "message": "成功", "data": self.usage(tenant)}
        raise AssertionError(operation)


class QuotaTests(unittest.TestCase):
    file = fixtures.SeedTests.file
    stage = fixtures.SeedTests.stage
    register = fixtures.SeedTests.register

    def setUp(self):
        fixtures.SeedTests.setUp(self)
        for index, group in enumerate(self.plan["groups"]):
            group.update(kind="system" if index == 0 else "tenant", count=100 if index == 0 else 10)
        self.plan["environment"].update(quota={"system_max_users": 200, "tenant_max_users": 100, "import_headroom_per_tenant": 60},
            tenants=[{"tenant_id": group["tenant_id"]} for group in self.plan["groups"][1:]])
        self.plan["plan_sha256"] = plan_hash({key: value for key, value in self.plan.items() if key != "plan_sha256"})
        Path(self.request["identity_plan"]["path"]).write_text(json.dumps(self.plan), encoding="utf-8")
        self.request["identity_plan"] = binding(Path(self.request["identity_plan"]["path"]))
        self.post["source_admin"] = {"subject_id": "101", "tenant_id": "system", "username": "admin", "client_address": "198.19.20.1"}
        (self.directory / "post-copy.json").write_text(json.dumps(self.post), encoding="utf-8")
        self.request["post_copy"] = binding(self.directory / "post-copy.json")
        self.request["post_verify"] = self.stage("post-copy", "verify", {"status": "post_copy_existing_data_verified",
            "registration": self.request["post_copy"], "worker_must_remain_stopped": True})
        self.register()
        self.context = SimpleNamespace(backend=self.backend, directory_root=self.directory, request=self.post, administrator=Mock())
        self.bridge = FakeBridge(model.targets(self.plan))
        self.guard = patch.object(quota, "guard")
        self.guard.start()
        self.addCleanup(self.guard.stop)

    def test_fixture_uses_current_http_dto_instead_of_application_internal_shape(self):
        backend = next(parent for parent in Path(__file__).resolve().parents if (parent / "openapi/openapi.json").is_file())
        schema = json.loads((backend / "openapi/openapi.json").read_text(encoding="utf-8"))["components"]["schemas"]
        observed = quota.observe(self.bridge, model.targets(self.plan)[0])
        self.assertEqual(set(observed["tenant"]["data"]), set(schema["TenantCapacityVo"]["properties"]))
        self.assertEqual(model.FIELDS | {"tenant_id", "status"}, set(schema["TenantVo"]["properties"]))

    def test_identity_verify_department_gate_runs_before_any_guard_or_producer(self):
        with patch.object(runtime, "current_guard") as guard, patch.object(runtime, "Producer") as producer:
            with self.assertRaises(ValueError):
                runtime.identity_run(self.context, self.request, "verify")
        guard.assert_not_called()
        producer.assert_not_called()

    def test_shutdown_failure_does_not_mask_unknown_write(self):
        self.context.output = self.directory / "seed-runtime/attempt-0004"
        original = TimeoutError("PUT 未知")
        bridge = Mock()
        bridge.call.side_effect = ValueError("注销失败")
        bridge.close.side_effect = ValueError("关闭失败")
        with patch.object(quota, "Bridge", return_value=bridge), patch.object(quota, "execute_body", side_effect=original), patch.object(quota, "cleanup_failure"):
            with self.assertRaises(TimeoutError) as caught: quota.execute_quotas(self.context, self.request, "quotas-apply")
        self.assertIs(caught.exception, original)


if __name__ == "__main__":
    unittest.main()
