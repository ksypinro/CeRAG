//! Member qualifiers (facts version 2, BP-14): for `a.b`, `recv.m()` and `Foo::bar`, the occurrence of
//! the member name records what it is accessed on, so the link step can resolve it.

use cerag_facts::FactSegment;
use cerag_parse::{Job, Overrides, Registry, worker::run_job};

fn facts(path: &str, src: &str) -> FactSegment {
    let reg = Registry::builtin();
    let lang = reg
        .detect(path, Some(src.as_bytes()), &Overrides::default())
        .map(|l| l.name.clone());
    run_job(&Job {
        path: path.into(),
        language: lang,
        bytes: src.as_bytes().to_vec(),
        occurrences: true,
        timeout_ms: 5_000,
    })
    .unwrap()
}

/// The qualifier of the first occurrence named `name`.
fn q(f: &FactSegment, name: &str) -> Option<String> {
    f.occurrences
        .iter()
        .find(|o| o.name == name)
        .unwrap_or_else(|| {
            panic!(
                "no occurrence {name}: {:?}",
                f.occurrences.iter().map(|o| &o.name).collect::<Vec<_>>()
            )
        })
        .qualifier
        .clone()
}

/// (path, source, [(member name, expected qualifier)]).
type Case = (
    &'static str,
    &'static str,
    &'static [(&'static str, Option<&'static str>)],
);

#[test]
fn member_names_record_what_they_are_accessed_on() {
    let cases: &[Case] = &[
        (
            "a.py",
            "import os\nclass A:\n    def run(self):\n        self.save()\n        os.path.join('a')\n        helper()\n",
            &[
                ("save", Some("self")),
                ("join", Some("os.path")),
                ("helper", None),
            ],
        ),
        (
            "a.ts",
            "class A { run() { this.save(); api.client.get(); helper(); } }\n",
            &[
                ("save", Some("this")),
                ("get", Some("api.client")),
                ("helper", None),
            ],
        ),
        (
            "a.go",
            "package a\nfunc (s *S) Run() { s.Save(); fmt.Println(1); helper() }\n",
            &[("Save", Some("s")), ("Println", Some("fmt")), ("helper", None)],
        ),
        (
            "a.rs",
            "fn run(s: &S) { s.save(); Store::new(); helper(); }\n",
            &[("save", Some("s")), ("new", Some("Store")), ("helper", None)],
        ),
        (
            "A.java",
            "class A { void run() { this.save(); repo.find(1); helper(); } }\n",
            &[("save", Some("this")), ("find", Some("repo")), ("helper", None)],
        ),
        (
            "A.cs",
            "class A { void Run() { this.Save(); repo.Find(1); Helper(); } }\n",
            &[("Save", Some("this")), ("Find", Some("repo")), ("Helper", None)],
        ),
        (
            "a.cpp",
            "void run(S* s) { s->save(); ns::helper(); other(); }\n",
            &[("save", Some("s")), ("helper", Some("ns")), ("other", None)],
        ),
    ];
    for (path, src, expect) in cases {
        let f = facts(path, src);
        for (name, want) in *expect {
            assert_eq!(q(&f, name).as_deref(), *want, "{path}: {name}");
        }
    }
}

#[test]
fn complex_receivers_are_members_without_a_qualifier() {
    let f = facts("a.py", "def f():\n    make()[0].save()\n");
    assert_eq!(q(&f, "save").as_deref(), Some(""));
}
