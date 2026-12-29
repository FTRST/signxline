//! Logs and metrics. Log output never contains the fields in [`REDACTED`].

use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use serde_json::{Map, Value};
use time::format_description::well_known::Rfc3339;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::format::{Writer, debug_fn};
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, FormattedFields, MakeWriter};
use tracing_subscriber::registry::LookupSpan;

use crate::config::{LogConfig, LogFormat};

/// Fields dropped from every log line, in events and in spans.
pub const REDACTED: &[&str] = &[
    "authorization",
    "cookie",
    "set-cookie",
    "cookies",
    "query",
    "uri",
    "password",
    "master_key",
    "documentBase64",
    "accessCode",
];

fn shown(field: &Field) -> bool {
    !REDACTED.contains(&field.name())
}

/// The process's Prometheus recorder, installed on first use.
pub fn metrics_handle() -> PrometheusHandle {
    static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
    HANDLE
        .get_or_init(|| {
            PrometheusBuilder::new()
                .install_recorder()
                // Another recorder is already global: render an empty one
                // rather than fail.
                .unwrap_or_else(|_| PrometheusBuilder::new().build_recorder().handle())
        })
        .clone()
}

/// A subscriber writing to `make_writer` in the configured format.
pub fn subscriber<W>(cfg: &LogConfig, make_writer: W) -> Box<dyn Subscriber + Send + Sync>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let level = LevelFilter::from_str(&cfg.level).unwrap_or(LevelFilter::INFO);
    let fields = debug_fn(
        |w: &mut Writer<'_>, field: &Field, value: &dyn fmt::Debug| {
            if shown(field) {
                write!(w, "{}={value:?} ", field.name())
            } else {
                Ok(())
            }
        },
    );
    let builder = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(make_writer)
        .fmt_fields(fields);
    match cfg.format {
        LogFormat::Pretty => Box::new(builder.finish()),
        LogFormat::Json => Box::new(builder.event_format(JsonEvent).finish()),
    }
}

/// Installs the global subscriber, writing to standard output.
pub fn init_tracing(cfg: &LogConfig) {
    let _ = tracing::subscriber::set_global_default(subscriber(cfg, std::io::stdout));
}

/// One JSON object per line: timestamp, level, target, the event's fields
/// and the fields of the spans it is in.
struct JsonEvent;

impl<S, N> FormatEvent<S, N> for JsonEvent
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut w: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut line = Map::new();
        let now = time::OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        line.insert("timestamp".into(), now.into());
        line.insert("level".into(), event.metadata().level().to_string().into());
        line.insert("target".into(), event.metadata().target().into());
        let mut fields = Map::new();
        event.record(&mut JsonFields(&mut fields));
        line.insert("fields".into(), Value::Object(fields));
        if let Some(scope) = ctx.event_scope() {
            let spans: Vec<Value> = scope
                .from_root()
                .map(|span| {
                    let ext = span.extensions();
                    let fields = ext
                        .get::<FormattedFields<N>>()
                        .map(|f| f.fields.trim_end().to_owned())
                        .unwrap_or_default();
                    serde_json::json!({ "name": span.name(), "fields": fields })
                })
                .collect();
            line.insert("spans".into(), Value::Array(spans));
        }
        writeln!(w, "{}", Value::Object(line))
    }
}

struct JsonFields<'a>(&'a mut Map<String, Value>);

impl Visit for JsonFields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if shown(field) {
            self.0
                .insert(field.name().into(), format!("{value:?}").into());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if shown(field) {
            self.0.insert(field.name().into(), value.into());
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        if shown(field) {
            self.0.insert(field.name().into(), value.into());
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if shown(field) {
            self.0.insert(field.name().into(), value.into());
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        if shown(field) {
            self.0.insert(field.name().into(), value.into());
        }
    }
}
