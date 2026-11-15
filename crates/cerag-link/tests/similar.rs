//! Near-duplicate clusters (ING-052, BP-19): copied definitions cluster across files, edited copies
//! still cluster, unrelated code and a definition's own file do not.

mod common;

use cerag_cas::MemoryStore;

const TOTAL: &str = "def total(items, rate):
    subtotal = 0
    for item in items:
        if item.active and item.quantity > 0:
            subtotal += item.price * item.quantity
        elif item.refund:
            subtotal -= item.price
    tax = subtotal * rate
    shipping = 5 if subtotal < 100 else 0
    return subtotal + tax + shipping
";

const SERVE: &str = "def serve(app, host, port):
    server = make_server(host, port, app)
    for signal_name in ('SIGINT', 'SIGTERM'):
        install_handler(signal_name, server.shutdown)
    try:
        server.serve_forever()
    finally:
        server.close()
        log.info('stopped %s:%d', host, port)
    return server.exit_code
";

#[test]
fn copied_definitions_cluster_and_unrelated_ones_do_not() {
    let f = |p: &str, s: String| (p.to_string(), s);
    let files = vec![
        f("billing/cart.py", format!("import os\n\n{TOTAL}\n{SERVE}")),
        // A copy with different whitespace and one changed literal.
        f(
            "legacy/cart_copy.py",
            format!("\n\n{}", TOTAL.replace("5 if", "7 if").replace("    tax", "\n    tax")),
        ),
        f("web/server.py", SERVE.replace("SERVE", "x").to_string()),
        f(
            "web/other.py",
            "def other(a, b):\n    values = [a * i for i in range(b)]\n    mapping = {k: v for k, v in zip(values, values[1:])}\n    if not mapping:\n        raise ValueError('empty input given to other')\n    best = max(mapping.items(), key=lambda kv: kv[1])\n    return best[0], len(values), sum(values) / len(values)\n".to_string(),
        ),
    ];
    let store = MemoryStore::default();
    let t = common::link_files(&store, &files).table;
    let node = |path: &str, q: &str| {
        (t.files.len() as u32..t.len() as u32)
            .find(|&n| t.node_path(n) == path && t.nodes.qualified[n as usize] == q)
            .unwrap_or_else(|| panic!("{path}#{q}"))
    };
    let file = |path: &str| t.files.iter().position(|p| p == path).unwrap() as u32;
    assert!(t.similar.fingerprinted >= 6, "{:?}", t.similar);
    let total = t
        .similar
        .cluster_of(node("billing/cart.py", "total"))
        .expect("total clusters");
    assert!(total.contains(&node("legacy/cart_copy.py", "total")), "{total:?}");
    let serve = t
        .similar
        .cluster_of(node("billing/cart.py", "serve"))
        .expect("serve clusters");
    assert!(serve.contains(&node("web/server.py", "serve")) || serve.contains(&file("web/server.py")));
    assert!(!serve.contains(&node("billing/cart.py", "total")));
    assert!(t.similar.cluster_of(node("web/other.py", "other")).is_none());
    // The copy file is mostly `total`, but a definition never joins its own file.
    if let Some(c) = t.similar.cluster_of(file("legacy/cart_copy.py")) {
        assert!(!c.contains(&node("legacy/cart_copy.py", "total")), "{c:?}");
    }
}
