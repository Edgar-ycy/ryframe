//! OpenTelemetry 导出、采样与追踪 provider。
//!
//! 集成 OpenTelemetry + tracing 生态：
//! - OTLP HTTP 导出（支持 Jaeger、Tempo、Datadog 等）
//! - 采样策略配置
//! - 优雅关闭
//!
//! # 使用示例
//!
//! ```text
//! use ryframe_adapters::telemetry::TelemetryConfig;
//!
//! // 配置链路追踪
//! let config = TelemetryConfig::default();
//!
//! ```

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use opentelemetry::{KeyValue, global, trace::TracerProvider};
use opentelemetry_otlp::{Protocol, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::{
    Resource,
    resource::TelemetryResourceDetector,
    runtime,
    trace::{
        BatchConfigBuilder, RandomIdGenerator, Sampler, SdkTracer, SdkTracerProvider, SpanData,
        SpanExporter, SpanLimits, span_processor_with_async_runtime::BatchSpanProcessor,
    },
};
use tracing::{info, warn};
use tracing_subscriber::{Layer, filter::FilterFn};

use crate::metrics::{
    record_otel_exporter_failure, record_otel_exporter_runtime_failure, set_otel_exporter_degraded,
};

// ============ 配置 ============

pub use ryframe_config::TelemetryConfig;

mod trace_context;
pub use trace_context::trace_context_port;

const TELEMETRY_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// 链路追踪守卫
///
/// 持有 `SdkTracerProvider` 和 `SdkTracer`。
/// 通过 `tracing_layer(local_span_target)` 获取可注册到 subscriber 的 Layer。
/// 离开作用域时自动 flush + shutdown。
#[must_use = "必须持有此守卫，否则 Trace 数据会在程序退出前丢失"]
pub struct TelemetryGuard {
    pub tracer_provider: Option<SdkTracerProvider>,
    pub tracer: Option<SdkTracer>,
    shutdown_timeout: Duration,
    shutdown_called: AtomicBool,
}

impl TelemetryGuard {
    /// 获取 tracing → OpenTelemetry 桥接 Layer
    ///
    /// 将此 layer 注册到 tracing_subscriber 中，所有 `tracing` Span 将自动导出为 OTel Span。
    ///
    /// 返回 `None` 表示链路追踪未启用。
    pub fn tracing_layer<S>(&self, local_span_target: &'static str) -> Option<impl Layer<S>>
    where
        S: tracing::Subscriber
            + for<'span> tracing_subscriber::registry::LookupSpan<'span>
            + 'static,
    {
        self.tracer.as_ref().map(|tracer| {
            // 只把 Span 导出到 OTLP：日志事件（尤其 sqlx 事件）可能包含未脱敏的
            // 查询文本；请求日志 Span 也保留在本地日志，避免身份字段外发。
            let filter = FilterFn::new(move |metadata| {
                metadata.is_span() && metadata.target() != local_span_target
            });
            tracing_opentelemetry::layer()
                .with_tracer(tracer.clone())
                .with_filter(filter)
        })
    }

    /// 主动关闭并在导出器无法完成 flush 时记录运行期失败。
    ///
    /// 此方法可安全重复调用；守卫析构时会自动调用，正常退出路径可提前调用以
    /// 便于控制关闭顺序。
    pub fn shutdown(&self) {
        let Some(provider) = self.tracer_provider.as_ref() else {
            return;
        };
        if self
            .shutdown_called
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        if provider
            .shutdown_with_timeout(self.shutdown_timeout)
            .is_err()
        {
            record_otel_exporter_runtime_failure();
            warn!(
                failure_stage = "shutdown",
                "OTLP 导出器关闭时未能在时限内完成 flush"
            );
        }
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ============ 初始化 ============

/// 初始化 OpenTelemetry TracerProvider 并设为全局
///
/// 返回 TelemetryGuard，必须在程序运行期间保持存活。
/// 通过 `guard.tracing_layer(local_span_target)` 获取 Layer 注册到 subscriber。
pub fn init_tracer_provider(
    config: &TelemetryConfig,
    build_commit: &'static str,
) -> TelemetryGuard {
    init_tracer_provider_with_http_client(config, build_commit, None)
}

/// 使用可选的显式 HTTP 客户端初始化追踪导出器。
///
/// 默认运行时传入 `None` 并使用 AWS-LC rustls 的平台信任库；私有 CA、受控代理或
/// 隔离 HTTPS 验证可以传入按同一安全策略构造的 reqwest 客户端。
pub fn init_tracer_provider_with_http_client(
    config: &TelemetryConfig,
    build_commit: &'static str,
    http_client: Option<reqwest::Client>,
) -> TelemetryGuard {
    if !config.enabled {
        set_otel_exporter_degraded(false);
        info!("链路追踪: 未启用");
        return TelemetryGuard {
            tracer_provider: None,
            tracer: None,
            shutdown_timeout: TELEMETRY_SHUTDOWN_TIMEOUT,
            shutdown_called: AtomicBool::new(false),
        };
    }

    global::set_text_map_propagator(opentelemetry_sdk::propagation::TraceContextPropagator::new());

    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http_without_environment()
        .with_endpoint(&config.endpoint)
        .with_timeout(Duration::from_secs(config.export_timeout_secs))
        .with_protocol(Protocol::HttpBinary)
        .with_headers(config.headers.clone().into_iter().collect());
    // 默认客户端也只能使用文件中的端点，不让 SDK 的代理发现读取宿主配置。
    let client = http_client.map(Ok).unwrap_or_else(|| {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(config.export_timeout_secs))
            .build()
    });
    let exporter = client
        .map_err(|_| ())
        .and_then(|client| exporter.with_http_client(client).build().map_err(|_| ()));
    let exporter = match exporter {
        Ok(exporter) => exporter,
        Err(_) => {
            record_otel_exporter_failure();
            warn!(
                failure_stage = "initialization",
                "OTLP 导出器创建失败，链路追踪降级为禁用"
            );
            return TelemetryGuard {
                tracer_provider: None,
                tracer: None,
                shutdown_timeout: TELEMETRY_SHUTDOWN_TIMEOUT,
                shutdown_called: AtomicBool::new(false),
            };
        }
    };

    let guard = build_telemetry_guard(config, build_commit, exporter, TELEMETRY_SHUTDOWN_TIMEOUT);
    let tracer_provider = guard
        .tracer_provider
        .as_ref()
        .expect("已启用链路追踪时必须存在 TracerProvider");
    global::set_tracer_provider(tracer_provider.clone());
    set_otel_exporter_degraded(false);

    info!(
        service_name = %config.service_name,
        sample_ratio = config.sample_ratio,
        "链路追踪已启用"
    );

    guard
}

fn build_telemetry_guard<E>(
    config: &TelemetryConfig,
    build_commit: &'static str,
    exporter: E,
    shutdown_timeout: Duration,
) -> TelemetryGuard
where
    E: SpanExporter + Send + 'static,
{
    let batch_config = BatchConfigBuilder::without_environment()
        .with_max_queue_size(config.max_queue_size)
        .with_max_export_batch_size(
            config
                .max_export_batch_size
                .unwrap_or_else(|| config.max_queue_size.min(512)),
        )
        .with_scheduled_delay(Duration::from_millis(config.scheduled_delay_millis))
        .with_max_export_timeout(Duration::from_secs(config.batch_export_timeout_secs))
        .with_max_concurrent_exports(config.max_concurrent_exports)
        .build();
    let span_processor = BatchSpanProcessor::builder_with_config(
        FailureCountingSpanExporter::new(exporter),
        runtime::Tokio,
        batch_config,
    )
    .build();
    let tracer_provider = SdkTracerProvider::builder_without_environment()
        .with_span_processor(span_processor)
        .with_sampler(Sampler::TraceIdRatioBased(config.sample_ratio))
        .with_id_generator(RandomIdGenerator::default())
        .with_span_limits(SpanLimits {
            max_attributes_per_span: config.span_limits.max_attributes_per_span,
            max_events_per_span: config.span_limits.max_events_per_span,
            max_links_per_span: config.span_limits.max_links_per_span,
            max_attributes_per_event: config.span_limits.max_attributes_per_event,
            max_attributes_per_link: config.span_limits.max_attributes_per_link,
        })
        .with_resource(telemetry_resource(config, build_commit))
        .build();

    let tracer = tracer_provider.tracer(config.service_name.clone());

    TelemetryGuard {
        tracer_provider: Some(tracer_provider),
        tracer: Some(tracer),
        shutdown_timeout,
        shutdown_called: AtomicBool::new(false),
    }
}

/// 为 OTLP exporter 统一记录运行期失败，避免导出线程的错误只停留在内部日志。
#[derive(Debug)]
struct FailureCountingSpanExporter<E> {
    inner: E,
}

impl<E> FailureCountingSpanExporter<E> {
    fn new(inner: E) -> Self {
        Self { inner }
    }
}

impl<E> SpanExporter for FailureCountingSpanExporter<E>
where
    E: SpanExporter,
{
    async fn export(&self, batch: Vec<SpanData>) -> opentelemetry_sdk::error::OTelSdkResult {
        let result = self.inner.export(batch).await;
        if result.is_err() {
            record_otel_exporter_runtime_failure();
            warn!(failure_stage = "export", "OTLP 导出失败，业务请求继续执行");
        }
        result
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> opentelemetry_sdk::error::OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }

    fn force_flush(&self) -> opentelemetry_sdk::error::OTelSdkResult {
        self.inner.force_flush()
    }

    fn set_resource(&mut self, resource: &Resource) {
        self.inner.set_resource(resource);
    }
}

fn telemetry_resource(config: &TelemetryConfig, build_commit: &'static str) -> Resource {
    Resource::builder_empty()
        .with_detector(Box::new(TelemetryResourceDetector))
        .with_attributes(
            config
                .resource_attributes
                .iter()
                .map(|(key, value)| KeyValue::new(key.clone(), value.clone())),
        )
        .with_attributes(vec![
            KeyValue::new(
                opentelemetry_semantic_conventions::resource::SERVICE_NAME,
                config.service_name.clone(),
            ),
            KeyValue::new(
                opentelemetry_semantic_conventions::resource::SERVICE_VERSION,
                env!("CARGO_PKG_VERSION"),
            ),
            KeyValue::new("vcs.ref.head.revision", build_commit),
        ])
        .build()
}

#[cfg(test)]
#[path = "../tests/internal/telemetry_file_only.rs"]
mod file_only_tests;
