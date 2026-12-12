from pathlib import Path

from workspace_directory import WorkspaceDirectory

from restore_build import file_digest
from restore_reference_plan import configuration_binding


def environment(test):
    local = Path(__file__).resolve().parents[2] / ".local-tests/python-unit"
    local.mkdir(parents=True, exist_ok=True)
    temporary = WorkspaceDirectory(dir=local)
    test.addCleanup(temporary.cleanup)
    backend = Path(temporary.name).resolve()
    config = backend / ".local-tests/client.cnf"
    config.parent.mkdir()
    config.write_text("[client]\nhost=127.0.0.1\nport=3306\nuser=test\npassword=fixture\n")
    executable = backend / "tool.exe"
    executable.write_bytes(b"unit-test-tool")
    configuration = backend / ".local-tests/config"
    configuration.mkdir()
    settings = configuration / "app.test.toml"
    settings.write_text('[object_storage]\nbackend="rustfs"\nendpoint="http://127.0.0.1:9000"\nregion="us-east-1"\naccess_key="access-fixture"\nsecret_key="secret-fixture"\n', encoding="utf-8")
    binding = configuration_binding(backend, configuration)
    plan = {"format_version": 1, "id": "restore-case", "target_side": "base",
            "work_dir": str(config.parent / "reference"),
            "tools": {name: {"path": str(executable), "sha256": file_digest(executable)["sha256"]}
                      for name in ("mysql", "mysqldump")}}
    for side in ("source", "target"):
        plan[side] = {"scope_id": side, "runtime_dir": str(config.parent / side),
                      "api_url": "http://127.0.0.1:3000",
                      "s3": {"endpoint": "http://127.0.0.1:9000", "region": "us-east-1",
                             "configuration": binding},
                      "databases": [{"key": key, "kind": kind, "mode": mode,
                                     "database": f"{side}_{key}", "server_uuid": "uuid-1", "defaults_file": str(config),
                                     "defaults_sha256": file_digest(config)["sha256"]}
                                    for key, kind, mode in (("control", "combined", "shared"), ("dedicated", "tenant", "dedicated"))]}
    plan["target"].update(worker_ready_url="http://127.0.0.1:3001/readyz",
                          frontend_url="http://127.0.0.1:4174")
    return backend, plan
