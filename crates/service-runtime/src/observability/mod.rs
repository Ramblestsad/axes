mod config;
mod grpc;
mod http;
mod logging;
mod metrics;
mod otlp;
mod trace;

pub use grpc::grpc_observability_layer;
pub use http::http_observability;
use opentelemetry::{global, trace::TracerProvider as _};
use opentelemetry_sdk::{
    metrics::SdkMeterProvider, propagation::TraceContextPropagator, trace::SdkTracerProvider,
};
pub use trace::{attach_traceparent, traceparent};

pub struct ObservabilityGuard {
    tracer_provider: SdkTracerProvider,
    meter_provider: Option<SdkMeterProvider>,
}

impl ObservabilityGuard {
    pub fn shutdown(self) -> anyhow::Result<()> {
        if let Some(meter_provider) = self.meter_provider {
            meter_provider.shutdown()?;
        }

        self.tracer_provider.shutdown()?;

        Ok(())
    }
}

pub fn init_observability(service: &str) -> ObservabilityGuard {
    let settings = config::ObservabilitySettings::from_env(service);
    let mut warnings = Vec::new();
    let tracer_provider = trace::build_tracer_provider(&settings, &mut warnings);
    let tracer = tracer_provider.tracer("axes");
    let meter_provider = if settings.should_enable_exporters() {
        metrics::build_meter_provider(&settings, &mut warnings)
    } else {
        None
    };

    global::set_text_map_propagator(TraceContextPropagator::new());
    global::set_tracer_provider(tracer_provider.clone());

    if let Some(provider) = meter_provider.as_ref() {
        global::set_meter_provider(provider.clone());
        metrics::init_metrics();
    }

    logging::init_tracing_subscriber(&settings.environment, settings.service_name, tracer);
    ::tracing::info!(environment = %settings.environment, "observability initialized");

    for warning in warnings {
        ::tracing::warn!(warning, "observability degraded");
    }

    ObservabilityGuard { tracer_provider, meter_provider }
}
