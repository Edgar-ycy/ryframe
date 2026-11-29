//! RyFrame 组合根库，集中暴露进程装配与受控维护能力。

mod build_source {
    include!(concat!(env!("OUT_DIR"), "/build_source.rs"));
}

pub use build_source::BUILD_COMMIT;

#[cfg(feature = "bin-api")]
pub mod app;
#[cfg(any(feature = "bin-api", feature = "bin-worker"))]
pub mod boot;
#[cfg(any(
    feature = "bin-api",
    feature = "bin-worker",
    feature = "bin-migrate",
    feature = "bin-tenant-data"
))]
pub mod business;
#[cfg(any(
    feature = "bin-api",
    feature = "bin-worker",
    feature = "bin-migrate",
    feature = "bin-tenant-data",
    feature = "bin-reset",
))]
pub mod crypto;
#[cfg(any(feature = "bin-api", feature = "bin-worker"))]
pub mod healthcheck;

#[cfg(feature = "bin-reset")]
pub mod reset;

#[cfg(any(feature = "bin-api", feature = "bin-worker", feature = "bin-migrate"))]
#[doc(hidden)]
pub mod database_diagnostic;
