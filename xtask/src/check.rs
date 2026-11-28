//! 智能检查的命令入口与稳定测试接口。

#[path = "check/architecture.rs"]
pub(crate) mod architecture;
#[path = "check/backend_sources.rs"]
mod backend_sources;
#[path = "check/cargo_command.rs"]
mod cargo_command;
#[path = "check/change_surface.rs"]
mod change_surface;
#[path = "check/consumer_context.rs"]
pub(crate) mod consumer_context;
#[path = "check/context.rs"]
mod context;
#[path = "check/cyclonedx.rs"]
pub(crate) mod cyclonedx;
#[path = "check/deployment_assets.rs"]
pub(crate) mod deployment_assets;
#[path = "check/execution.rs"]
mod execution;
#[path = "check/feature.rs"]
mod feature;
#[path = "check/full_stack_workflow.rs"]
mod full_stack_workflow;
#[path = "check/language.rs"]
pub(crate) mod language;
#[path = "check/local_date.rs"]
mod local_date;
#[path = "check/metrics.rs"]
pub(crate) mod metrics;
#[path = "check/model.rs"]
mod model;
#[path = "check/permission_routes.rs"]
pub(crate) mod permission_routes;
#[path = "check/plan.rs"]
mod plan;
#[path = "check/policy_tasks.rs"]
mod policy_tasks;
#[path = "check/prerelease.rs"]
pub(crate) mod prerelease;
#[path = "check/python_environment.rs"]
pub(crate) mod python_environment;
#[path = "check/python_suite.rs"]
pub(crate) mod python_suite;
#[path = "check/removed_identity.rs"]
pub(crate) mod removed_identity;
#[path = "check/resource.rs"]
mod resource;
#[path = "check/selection.rs"]
mod selection;
#[path = "check/snapshot.rs"]
mod snapshot;
#[path = "check/supply_chain.rs"]
pub(crate) mod supply_chain;
#[path = "check/task_plan.rs"]
mod task_plan;
#[path = "check/task_registry.rs"]
mod task_registry;
#[path = "check/trivy.rs"]
pub(crate) mod trivy;

#[allow(unused_imports)]
pub(crate) use backend_sources::check_backend_sources;
pub(crate) use cargo_command::ci_test_jobs_from;
#[allow(unused_imports)]
pub(crate) use cargo_command::{
    WORKSPACE_CLIPPY_ARGS, backend_package_operation_args, cargo_operation_jobs,
    default_test_jobs_from, worker_lib_test_args, workspace_clippy_args, workspace_test_args,
};
#[allow(unused_imports)]
pub(crate) use change_surface::{
    ChangeCategory, ChangeSurfacePolicy, ChangeSurfaceReport, RepositoryKind,
    analyze_change_surface, append_changed_file_size_warnings, load_change_surface_policy,
    parse_change_surface_policy,
};
#[allow(unused_imports)]
pub(crate) use context::{
    BACKEND_CI_TARGET_DIR, BACKEND_SMART_TARGET_DIR, BACKEND_VERIFY_TARGET_DIR,
    RESOURCE_CI_TARGET_DIR, RESOURCE_VERIFY_TARGET_DIR, VerifyExecutionContext, VerifyJobBudget,
    VerifyTargetPolicy, ci_environment_from, ci_target_policy, ci_target_policy_from,
    resolve_target_dir, verify_job_budget_from, verify_target_policy_from,
};
pub(crate) use execution::ci_consumer_contract_against_committed_snapshot;
#[allow(unused_imports)]
pub(crate) use execution::verify;
#[allow(unused_imports)]
pub(crate) use execution::{
    CheckExecutionState, TaskExecutionMode, execute_registered_task, preflight_trusted_ref,
    run_parallel_tasks,
};
#[allow(unused_imports)]
pub(crate) use execution::{PYTHON_TEST_ARGS, SMART_BACKEND_OPERATIONS, SMART_FEATURE_OPERATIONS};
#[allow(unused_imports)]
pub(crate) use feature::{
    feature_operation_args, feature_test_args, minimal_workspace_check_args,
    validate_feature_combination,
};
#[allow(unused_imports)]
pub(crate) use model::{
    BackendSnapshotProfile, ConsumerContractPlan, FrontendProfile, VerifySelection, WorkspaceGraph,
};
#[allow(unused_imports)]
pub(crate) use plan::{
    CheckPlanMode, CheckTaskPlan, build_task_plan, plan, render_task_plan, select_check_mode,
    tasks_for, validate_plan,
};
#[allow(unused_imports)]
pub(crate) use policy_tasks::{
    POLICY_TASKS, PolicyProfile, PolicyTask, PolicyTaskInvocation, STRICT_MIGRATION_HISTORY_ARGS,
    policy_tasks,
};
#[allow(unused_imports)]
pub(crate) use resource::{
    ResourceWorkspaceProfile, resolve_frontend_dir, resource_test_executable_from_messages,
    resource_workspace_compilation, resource_workspace_control,
    targeted_resource_workspace_compilation, validate_resource_conflict_tests,
};
#[allow(unused_imports)]
pub(crate) use selection::{
    changed_paths, changed_paths_between, classify_changes, complete_verify_selection,
    frontend_profile_commands, load_resource_workspace_graph, load_workspace_graph,
    needs_consumer_contract, reverse_dependency_closure,
};
#[allow(unused_imports)]
pub(crate) use snapshot::{
    BackendSnapshots, backend_snapshot_export_args, consumer_contract_arguments,
    consumer_contract_command, consumer_contract_plan, load_consumer_contract_plan,
    package_tests_generate_snapshots, prepare_backend_snapshots,
    prepare_consumer_backend_snapshots, verify_backend_snapshots,
};
#[allow(unused_imports)]
pub(crate) use task_plan::{
    TASK_REGISTRY, TaskExecutor, TaskPlan, TaskRepository, TaskSpec, TaskStage,
    TaskWorkingDirectory,
};
