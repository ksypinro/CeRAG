//! The bus conformance suite against a live NATS JetStream server (BP-23). Set `CERAG_TEST_NATS` to
//! `host:port` (`deploy/compose/compose.yaml` starts one on 4222); without it the test prints why and
//! passes. The in-process bus runs the same suite in its unit tests.

use cerag_server::bus::conformance;
use cerag_server::jetstream::JetStream;

fn nats() -> Option<JetStream> {
    match std::env::var("CERAG_TEST_NATS") {
        Ok(a) if !a.is_empty() => Some(JetStream::connect(&a).unwrap()),
        _ => {
            eprintln!("skipped: set CERAG_TEST_NATS to host:port to run against JetStream");
            None
        }
    }
}

fn prefix() -> String {
    format!("T{}X", std::process::id())
}

#[test]
fn jetstream_conformance() {
    let Some(js) = nats() else { return };
    let p = prefix();
    conformance::dedup_and_filters(&js, &p);
    conformance::redelivery(&js, &p);
    conformance::nak_ack_term(&js, &p);
    for s in ["DEDUP", "REDELIVER", "SETTLE"] {
        js.delete_stream(&format!("{p}{s}")).unwrap();
    }
}
