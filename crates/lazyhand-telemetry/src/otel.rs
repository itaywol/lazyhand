use std::path::PathBuf;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::layer::SubscriberExt;

use crate::TelemetryError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceTarget {
    None,
    Console,
    File(PathBuf),
    Otlp(String),
    StdoutOtel,
}

impl TraceTarget {
    pub fn parse(spec: &str) -> Result<Self, TelemetryError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() || trimmed == "none" {
            Ok(TraceTarget::None)
        } else if trimmed == "console" {
            Ok(TraceTarget::Console)
        } else if trimmed == "stdout-otel" {
            Ok(TraceTarget::StdoutOtel)
        } else if let Some(path) = trimmed.strip_prefix("file:") {
            Ok(TraceTarget::File(PathBuf::from(path)))
        } else if let Some(url) = trimmed.strip_prefix("otlp:") {
            Ok(TraceTarget::Otlp(url.to_string()))
        } else {
            Err(TelemetryError::Otel(format!(
                "unknown --trace target `{spec}`; expected `console`, `file:<path>`, `otlp:<url>`, or `stdout-otel`"
            )))
        }
    }
}

/// Flushes and shuts down the OpenTelemetry `SdkTracerProvider` on drop.
pub struct OtelGuard {
    provider: SdkTracerProvider,
}

impl OtelGuard {
    pub fn shutdown(self) {
        let _ = self.provider.shutdown();
    }
}

impl Drop for OtelGuard {
    fn drop(&mut self) {
        let _ = self.provider.shutdown();
    }
}

pub fn init_otlp_tracer(endpoint: &str) -> Result<OtelGuard, TelemetryError> {
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint.to_string())
        .build()
        .map_err(|e| TelemetryError::Otel(e.to_string()))?;

    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .build();
    install_otel_subscriber(&provider);
    Ok(OtelGuard { provider })
}

pub fn init_stdout_otel_tracer() -> Result<OtelGuard, TelemetryError> {
    let exporter = opentelemetry_stdout::SpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter)
        .build();
    install_otel_subscriber(&provider);
    Ok(OtelGuard { provider })
}

fn install_otel_subscriber(provider: &SdkTracerProvider) {
    let tracer = provider.tracer("lazyhand");
    let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
    let subscriber = tracing_subscriber::registry().with(otel_layer);
    let _ = tracing::subscriber::set_global_default(subscriber);
}
