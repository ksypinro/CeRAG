//! Live check of the proxy's CONNECT tunnel against a public registry. Ignored by default: it needs
//! the network. `cargo test -p cerag-sandbox --test proxy_live -- --ignored --nocapture`.

#[test]
#[ignore]
fn connect_reaches_an_allowed_registry() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("egress.jsonl");
    let p = cerag_sandbox::egress::Proxy::start(
        cerag_sandbox::egress::Policy {
            allow: vec!["pypi.org".into()],
            upload_cap_bytes: 1 << 20,
            ..Default::default()
        },
        &log,
    )
    .unwrap();
    let o = std::process::Command::new("/usr/bin/curl")
        .args([
            "-sS",
            "-v",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "-x",
            &format!("http://127.0.0.1:{}", p.port()),
            "https://pypi.org/simple/setuptools/",
        ])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    eprintln!(
        "{}",
        err.lines()
            .filter(|l| l.starts_with('*') || l.starts_with('<') || l.starts_with('>'))
            .take(30)
            .collect::<Vec<_>>()
            .join("\n")
    );
    drop(p);
    eprintln!("{}", std::fs::read_to_string(&log).unwrap());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "200");
}
