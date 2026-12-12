use std::{collections::BTreeMap, sync::Arc};

use opentelemetry::{
    Context, global,
    propagation::{Extractor, Injector},
};
use ryframe_application::{PersistedTraceContext, TraceContextPort};
use tracing_opentelemetry::OpenTelemetrySpanExt;

pub fn trace_context_port() -> Arc<dyn TraceContextPort> {
    Arc::new(OpenTelemetryTraceContext)
}

struct OpenTelemetryTraceContext;

impl TraceContextPort for OpenTelemetryTraceContext {
    fn current(&self) -> PersistedTraceContext {
        let context = Context::current();
        let mut carrier = HeaderCarrier::default();
        global::get_text_map_propagator(|propagator| {
            propagator.inject_context(&context, &mut carrier);
        });
        PersistedTraceContext {
            traceparent: carrier.0.remove("traceparent"),
            tracestate: carrier.0.remove("tracestate"),
        }
    }

    fn set_parent(
        &self,
        span: &tracing::Span,
        traceparent: Option<&str>,
        tracestate: Option<&str>,
    ) {
        let mut values = BTreeMap::new();
        if let Some(traceparent) = traceparent.filter(|value| !value.trim().is_empty()) {
            values.insert("traceparent".to_owned(), traceparent.to_owned());
        }
        if let Some(tracestate) = tracestate.filter(|value| !value.trim().is_empty()) {
            values.insert("tracestate".to_owned(), tracestate.to_owned());
        }
        let carrier = HeaderCarrier(values);
        let parent = global::get_text_map_propagator(|propagator| propagator.extract(&carrier));
        let _ = span.set_parent(parent);
    }
}

#[derive(Default)]
struct HeaderCarrier(BTreeMap<String, String>);

impl Injector for HeaderCarrier {
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.to_ascii_lowercase(), value);
    }
}

impl Extractor for HeaderCarrier {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(&key.to_ascii_lowercase()).map(String::as_str)
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }
}
