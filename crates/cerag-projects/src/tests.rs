//! Fixture tests for every ecosystem: one monorepo with npm workspaces, uv, pip requirements, a Cargo
//! workspace, a Go module, Maven, Gradle with a version catalogue, CMake with Conan and vcpkg, .NET with
//! central package versions, Bazel, licences and configuration files.

use super::*;
use std::collections::BTreeMap;

const MIT: &str = "MIT License\n\nCopyright (c) 2026 Acme\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software and associated documentation files (the \"Software\")...\n";

fn fixture() -> Vec<(&'static str, &'static str)> {
    vec![
        ("LICENSE", MIT),
        ("README.md", "# Mono\n"),
        (
            "package.json",
            r#"{ "name": "mono", "private": true, "workspaces": ["packages/*"], "devDependencies": { "typescript": "^5.0.0" } }"#,
        ),
        (
            "package-lock.json",
            r#"{ "name": "mono", "lockfileVersion": 3, "packages": {
  "": { "name": "mono", "workspaces": ["packages/*"], "devDependencies": { "typescript": "^5.0.0" } },
  "packages/web": { "name": "@acme/web", "dependencies": { "react": "^18.2.0", "@acme/ui": "*" } },
  "packages/ui": { "name": "@acme/ui", "version": "1.0.0" },
  "node_modules/@acme/ui": { "resolved": "packages/ui", "link": true },
  "node_modules/@acme/web": { "resolved": "packages/web", "link": true },
  "node_modules/react": { "version": "18.2.0", "resolved": "https://registry.npmjs.org/react/-/react-18.2.0.tgz", "integrity": "sha512-react", "license": "MIT", "dependencies": { "loose-envify": "^1.1.0" } },
  "node_modules/loose-envify": { "version": "1.4.0", "integrity": "sha512-le", "dependencies": { "js-tokens": "^3.0.0 || ^4.0.0" } },
  "node_modules/js-tokens": { "version": "4.0.0", "integrity": "sha512-jt" },
  "node_modules/typescript": { "version": "5.4.5", "integrity": "sha512-ts", "dev": true }
} }"#,
        ),
        (
            "packages/web/package.json",
            r#"{ "name": "@acme/web", "dependencies": { "react": "^18.2.0", "@acme/ui": "workspace:*" }, "bin": { "web": "cli.js" }, "scripts": { "test": "vitest" } }"#,
        ),
        (
            "packages/web/tsconfig.json",
            "{\n  // composite build\n  \"compilerOptions\": { \"composite\": true, },\n  \"references\": [{ \"path\": \"../ui\" }],\n}\n",
        ),
        ("packages/web/src/app.tsx", "export const App = 1;\n"),
        ("packages/web/cli.js", "\n"),
        (
            "packages/ui/package.json",
            r#"{ "name": "@acme/ui", "version": "1.0.0", "license": "MIT", "main": "index.js" }"#,
        ),
        ("packages/ui/index.js", "\n"),
        (
            "services/api/pyproject.toml",
            r#"[project]
name = "api"
version = "0.3.0"
dependencies = ["requests>=2.31", "fastapi"]

[project.optional-dependencies]
speed = ["orjson>=3"]

[dependency-groups]
dev = ["pytest>=8"]

[project.scripts]
api-serve = "api.main:run"

[tool.importlinter]
root_package = "api"

[[tool.importlinter.contracts]]
name = "Layers"
type = "layers"
layers = ["api.web", "api.domain", "api.store"]
"#,
        ),
        (
            "services/api/uv.lock",
            r#"version = 1

[[package]]
name = "api"
version = "0.3.0"
source = { editable = "." }
dependencies = [{ name = "requests" }, { name = "fastapi" }]

[[package]]
name = "requests"
version = "2.31.0"
source = { registry = "https://pypi.org/simple" }
dependencies = [{ name = "certifi" }, { name = "idna" }]
sdist = { url = "https://x/requests.tar.gz", hash = "sha256:req" }

[[package]]
name = "certifi"
version = "2024.2.2"
source = { registry = "https://pypi.org/simple" }

[[package]]
name = "idna"
version = "3.6"
source = { registry = "https://pypi.org/simple" }

[[package]]
name = "fastapi"
version = "0.110.0"
source = { registry = "https://pypi.org/simple" }

[[package]]
name = "pytest"
version = "8.1.1"
source = { registry = "https://pypi.org/simple" }
"#,
        ),
        ("services/api/api/__init__.py", ""),
        ("services/api/api/main.py", "def run():\n    pass\n"),
        ("services/api/tests/test_main.py", "def test_run():\n    pass\n"),
        (
            "tools/requirements.txt",
            "# tools\nclick==8.1.7 \\\n    --hash=sha256:click\nrich>=13\n-e ../services/api\n",
        ),
        ("tools/requirements-dev.txt", "black==24.2.0\n"),
        ("tools/run.py", "print(1)\n"),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\nanyhow = \"1.0\"\n",
        ),
        (
            "crates/core/Cargo.toml",
            "[package]\nname = \"core\"\nversion = \"0.1.0\"\nlicense = \"MIT OR Apache-2.0\"\n\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nanyhow = { workspace = true }\n\n[dev-dependencies]\nserde_json = \"1\"\n",
        ),
        ("crates/core/src/lib.rs", "pub fn f() {}\n"),
        ("crates/core/tests/it.rs", "#[test]\nfn t() {}\n"),
        (
            "crates/cli/Cargo.toml",
            "[package]\nname = \"cli\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\nclap = \"4\"\n",
        ),
        ("crates/cli/src/main.rs", "fn main() {}\n"),
        (
            "Cargo.lock",
            r#"version = 3

[[package]]
name = "anyhow"
version = "1.0.80"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "anyhowsum"

[[package]]
name = "clap"
version = "4.5.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "clapsum"
dependencies = ["clap_builder"]

[[package]]
name = "clap_builder"
version = "4.5.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "cbsum"

[[package]]
name = "cli"
version = "0.1.0"
dependencies = ["clap", "core"]

[[package]]
name = "core"
version = "0.1.0"
dependencies = ["anyhow", "serde", "serde_json"]

[[package]]
name = "serde"
version = "1.0.200"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "serdesum"

[[package]]
name = "serde_json"
version = "1.0.115"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "sjsum"
dependencies = ["serde 1.0.200"]
"#,
        ),
        (
            "go/go.mod",
            "module example.com/svc\n\ngo 1.22\n\nrequire (\n\tgithub.com/pkg/errors v0.9.1\n\tgolang.org/x/sync v0.6.0 // indirect\n)\n",
        ),
        (
            "go/go.sum",
            "github.com/pkg/errors v0.9.1 h1:errsum=\ngithub.com/pkg/errors v0.9.1/go.mod h1:mod=\ngolang.org/x/sync v0.6.0 h1:syncsum=\n",
        ),
        ("go/cmd/svc/main.go", "package main\n"),
        ("go/internal/store/store.go", "package store\n"),
        ("go/internal/store/store_test.go", "package store\n"),
        (
            "java/pom.xml",
            r#"<?xml version="1.0"?>
<project>
  <groupId>com.acme</groupId>
  <artifactId>billing</artifactId>
  <version>1.2.0</version>
  <licenses><license><name>Apache-2.0</name></license></licenses>
  <properties><guava.version>33.0.0-jre</guava.version></properties>
  <dependencies>
    <dependency><groupId>com.google.guava</groupId><artifactId>guava</artifactId><version>${guava.version}</version></dependency>
    <dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.10.0</version><scope>test</scope></dependency>
  </dependencies>
</project>
"#,
        ),
        ("java/src/main/java/com/acme/App.java", "class App {}\n"),
        ("java/src/test/java/com/acme/AppTest.java", "class AppTest {}\n"),
        (
            "java/src/main/java/module-info.java",
            "module com.acme.billing {\n  requires transitive com.google.common;\n  exports com.acme.billing.api;\n  exports com.acme.billing.spi to com.acme.plugins;\n}\n",
        ),
        (
            "java/src/main/resources/application.yml",
            "spring:\n  datasource:\n    url: jdbc:postgresql://db/billing\n",
        ),
        (
            "android/settings.gradle.kts",
            "rootProject.name = \"droid\"\ninclude(\":app\", \":lib\")\n",
        ),
        (
            "android/gradle/libs.versions.toml",
            "[versions]\ncoroutines = \"1.8.0\"\n\n[libraries]\nkotlinx-coroutines = { module = \"org.jetbrains.kotlinx:kotlinx-coroutines-core\", version.ref = \"coroutines\" }\n",
        ),
        (
            "android/app/build.gradle.kts",
            "plugins { id(\"com.android.application\") }\n\ndependencies {\n    implementation(project(\":lib\"))\n    implementation(\"com.squareup.okhttp3:okhttp:4.12.0\")\n    implementation(libs.kotlinx.coroutines)\n    testImplementation(\"junit:junit:4.13.2\")\n}\n",
        ),
        (
            "android/app/gradle.lockfile",
            "# lock\ncom.squareup.okhttp3:okhttp:4.12.0=releaseRuntimeClasspath\ncom.squareup.okio:okio:3.6.0=releaseRuntimeClasspath\njunit:junit:4.13.2=testRuntimeClasspath\nempty=\n",
        ),
        ("android/app/src/main/kotlin/App.kt", "class App\n"),
        ("android/lib/build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
        ("android/lib/src/main/kotlin/Lib.kt", "class Lib\n"),
        (
            "native/CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.20)\nproject(engine VERSION 2.1 LANGUAGES CXX)\nfind_package(ZLIB 1.2 REQUIRED)\nadd_library(engine src/engine.cpp)\nadd_executable(enginecli src/main.cpp)\ntarget_link_libraries(enginecli PRIVATE engine ZLIB::ZLIB)\nadd_test(NAME engine_test COMMAND enginecli --selftest)\n",
        ),
        (
            "native/conanfile.txt",
            "[requires]\nfmt/10.2.1\n\n[tool_requires]\ncmake/3.28.1\n",
        ),
        (
            "native/conan.lock",
            r#"{ "version": "0.5", "requires": ["fmt/10.2.1#rev1%1700000000"], "build_requires": ["cmake/3.28.1#rev2%1700000000"] }"#,
        ),
        (
            "native/vcpkg.json",
            r#"{ "name": "engine", "dependencies": ["boost-asio", { "name": "gtest", "host": true }] }"#,
        ),
        ("native/src/engine.cpp", "int f() { return 1; }\n"),
        ("native/src/main.cpp", "int main() {}\n"),
        (
            "dotnet/Directory.Packages.props",
            "<Project><ItemGroup><PackageVersion Include=\"Serilog\" Version=\"3.1.1\" /></ItemGroup></Project>",
        ),
        (
            "dotnet/Lib/Lib.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework><PackageLicenseExpression>MIT</PackageLicenseExpression></PropertyGroup><ItemGroup><PackageReference Include=\"Newtonsoft.Json\" Version=\"13.0.3\" /></ItemGroup></Project>",
        ),
        (
            "dotnet/App/App.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n<PropertyGroup><OutputType>Exe</OutputType></PropertyGroup>\n<ItemGroup>\n<ProjectReference Include=\"..\\Lib\\Lib.csproj\" />\n<PackageReference Include=\"Serilog\" />\n</ItemGroup>\n</Project>",
        ),
        (
            "dotnet/App/packages.lock.json",
            r#"{ "version": 1, "dependencies": { "net8.0": {
  "Serilog": { "type": "Direct", "requested": "[3.1.1, )", "resolved": "3.1.1", "contentHash": "serilogsum" },
  "Newtonsoft.Json": { "type": "Transitive", "resolved": "13.0.3", "contentHash": "njsum" },
  "lib": { "type": "Project", "dependencies": { "Newtonsoft.Json": "[13.0.3, )" } }
} } }"#,
        ),
        ("dotnet/App/Program.cs", "class P {}\n"),
        ("dotnet/Lib/Lib.cs", "class L {}\n"),
        (
            "bazel/MODULE.bazel",
            "module(name = \"mono_bazel\", version = \"0.1\")\nbazel_dep(name = \"rules_cc\", version = \"0.0.9\")\nbazel_dep(name = \"googletest\", version = \"1.14.0\", dev_dependency = True)\n",
        ),
        (
            "bazel/lib/BUILD",
            "cc_library(\n    name = \"lib\",\n    srcs = [\"lib.cc\"],\n    visibility = [\"//app:__pkg__\"],\n)\n",
        ),
        (
            "bazel/app/BUILD.bazel",
            "load(\"@rules_cc//cc:defs.bzl\", \"cc_binary\")\n\ncc_binary(\n    name = \"app\",\n    srcs = [\"main.cc\"],\n    deps = [\"//lib\"],\n)\n\ncc_test(name = \"app_test\", srcs = [\"app_test.cc\"], deps = [\":app\"])\n",
        ),
        ("bazel/lib/lib.cc", "\n"),
        ("bazel/app/main.cc", "\n"),
        (
            ".github/workflows/ci.yml",
            "name: ci\non: push\nenv:\n  CARGO_TERM_COLOR: always\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - run: make\n        env:\n          RUST_LOG: debug\n",
        ),
        (
            "docker-compose.yml",
            "services:\n  web:\n    image: web\n    environment:\n      - DATABASE_URL=postgres://db\n      - PORT\n  db:\n    image: postgres\n",
        ),
        (
            "Dockerfile",
            "FROM rust:1.80\nARG PROFILE=release\nENV PORT=8080 RUST_LOG=info\n",
        ),
        (
            "deploy/api.yaml",
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: api\nspec:\n  template:\n    spec:\n      containers:\n        - name: api\n          env:\n            - name: DATABASE_URL\n              value: x\n---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: api-config\ndata:\n  FEATURE_FLAGS: on\n",
        ),
        (
            "infra/main.tf",
            "variable \"region\" {\n  default = \"eu\"\n}\n\nresource \"aws_s3_bucket\" \"assets\" {\n}\n",
        ),
        (".env.example", "# keys\nAPI_KEY=\nexport SENTRY_DSN=x\n"),
    ]
}

fn graph() -> ProjectGraph {
    let files = fixture();
    let mut paths: Vec<String> = files.iter().map(|(p, _)| p.to_string()).collect();
    paths.sort();
    let contents: BTreeMap<String, Vec<u8>> = files
        .iter()
        .filter(|(p, _)| is_project_file(p))
        .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
        .collect();
    analyse(&paths, &contents, &Overrides::default())
}

fn project<'a>(g: &'a ProjectGraph, root: &str, family: Family) -> (u32, &'a Project) {
    let i = g
        .projects
        .iter()
        .position(|p| p.root == root && p.family == family)
        .unwrap_or_else(|| {
            panic!(
                "no {family:?} project at `{root}`: {:#?}",
                g.projects
                    .iter()
                    .map(|p| (&p.root, p.family, &p.name))
                    .collect::<Vec<_>>()
            )
        });
    (i as u32, &g.projects[i])
}

fn dep<'a>(g: &'a ProjectGraph, p: u32, name: &str) -> &'a Dependency {
    g.deps_of(p).find(|d| d.name == name).unwrap_or_else(|| {
        panic!(
            "no dependency {name}: {:?}",
            g.deps_of(p).map(|d| &d.name).collect::<Vec<_>>()
        )
    })
}

fn targets(g: &ProjectGraph, p: u32) -> Vec<(String, &'static str)> {
    let mut v: Vec<(String, &'static str)> = g
        .targets_of(p)
        .map(|(_, t)| (t.name.clone(), t.kind.name()))
        .collect();
    v.sort();
    v
}

#[test]
fn projects_and_assignment() {
    let g = graph();
    assert!(g.warnings.is_empty(), "{:?}", g.warnings);
    let names: Vec<(&str, &str)> = g
        .projects
        .iter()
        .map(|p| (p.root.as_str(), p.name.as_str()))
        .collect();
    for want in [
        ("", "mono"),
        ("packages/web", "@acme/web"),
        ("packages/ui", "@acme/ui"),
        ("services/api", "api"),
        ("tools", "tools"),
        ("crates/core", "core"),
        ("crates/cli", "cli"),
        ("go", "example.com/svc"),
        ("java", "com.acme:billing"),
        ("android", "droid"),
        ("android/app", "app"),
        ("native", "engine"),
        ("dotnet/App", "App"),
        ("dotnet/Lib", "Lib"),
        ("bazel", "mono_bazel"),
    ] {
        assert!(names.contains(&want), "{want:?} in {names:?}");
    }
    // Two projects share the root: npm and the Cargo workspace. Files go by extension.
    let (web, _) = project(&g, "packages/web", Family::Js);
    assert_eq!(g.project_of("packages/web/src/app.tsx"), Some(web));
    let (api, _) = project(&g, "services/api", Family::Python);
    assert_eq!(g.project_of("services/api/api/main.py"), Some(api));
    let (cargo_root, ws) = project(&g, "", Family::Rust);
    assert_eq!(ws.kind, "workspace");
    let (npm_root, _) = project(&g, "", Family::Js);
    assert_eq!(
        g.project_of("README.md"),
        Some(npm_root),
        "the first project at a root takes other files"
    );
    assert_ne!(cargo_root, npm_root);
    let (core, c) = project(&g, "crates/core", Family::Rust);
    assert_eq!(g.project_of("crates/core/src/lib.rs"), Some(core));
    assert_eq!(c.workspace, Some(cargo_root), "a Cargo workspace member");
    assert_eq!(
        g.projects[web as usize].workspace,
        Some(npm_root),
        "an npm workspace member"
    );
    // Every file belongs to at most one project, and only the deepest root's.
    for (path, _) in fixture() {
        if let Some(p) = g.project_of(path) {
            let root = &g.projects[p as usize].root;
            assert!(
                root.is_empty() || path.starts_with(&format!("{root}/")),
                "{path} in {root}"
            );
        }
    }
    assert_eq!(g.find("@acme/ui").len(), 1);
    assert_eq!(g.find("packages/ui"), g.find("@acme/ui"));
}

#[test]
fn npm_workspaces_and_lockfile() {
    let g = graph();
    let (web, _) = project(&g, "packages/web", Family::Js);
    let (ui, uip) = project(&g, "packages/ui", Family::Js);
    let react = dep(&g, web, "react");
    assert_eq!(react.version.as_deref(), Some("18.2.0"));
    assert_eq!(react.requirement, "^18.2.0");
    assert_eq!(react.line, 1);
    let pk = &g.packages[react.package.unwrap() as usize];
    assert_eq!(pk.integrity.as_deref(), Some("sha512-react"));
    assert_eq!(pk.licence.as_deref(), Some("MIT"));
    assert_eq!(pk.lockfile, "package-lock.json");
    assert_eq!(
        dep(&g, web, "@acme/ui").internal,
        Some(ui),
        "workspace:* is internal"
    );
    let trans: Vec<(&str, Option<&str>)> = g
        .deps_of(web)
        .filter(|d| !d.direct)
        .map(|d| (d.name.as_str(), d.version.as_deref()))
        .collect();
    assert_eq!(
        trans,
        [("js-tokens", Some("4.0.0")), ("loose-envify", Some("1.4.0"))]
    );
    assert_eq!(
        g.deps_of(ui).count(),
        0,
        "ui has no dependencies, direct or transitive"
    );
    let (root, _) = project(&g, "", Family::Js);
    let ts = dep(&g, root, "typescript");
    assert_eq!((ts.scope, ts.version.as_deref()), (DepScope::Dev, Some("5.4.5")));
    assert_eq!(uip.licence.as_deref(), Some("MIT"));
    assert_eq!(
        targets(&g, web),
        [("test".to_string(), "test"), ("web".into(), "binary")]
    );
    assert_eq!(targets(&g, ui), [("@acme/ui".to_string(), "library")]);
    assert!(g.projects[web as usize].ecosystems.contains(&"npm".to_string()));
}

#[test]
fn python_pyproject_uv_and_requirements() {
    let g = graph();
    let (api, a) = project(&g, "services/api", Family::Python);
    assert_eq!(a.version.as_deref(), Some("0.3.0"));
    assert!(a.ecosystems.contains(&"uv".to_string()));
    let r = dep(&g, api, "requests");
    assert_eq!(
        (r.requirement.as_str(), r.version.as_deref()),
        (">=2.31", Some("2.31.0"))
    );
    assert_eq!(
        g.packages[r.package.unwrap() as usize].integrity.as_deref(),
        Some("sha256:req")
    );
    assert_eq!(dep(&g, api, "orjson").scope, DepScope::Optional);
    assert_eq!(dep(&g, api, "pytest").scope, DepScope::Dev);
    let trans: Vec<&str> = g
        .deps_of(api)
        .filter(|d| !d.direct)
        .map(|d| d.name.as_str())
        .collect();
    assert_eq!(trans, ["certifi", "idna"]);
    assert_eq!(
        targets(&g, api),
        [
            ("api".to_string(), "library"),
            ("api-serve".into(), "binary"),
            ("tests".into(), "test")
        ]
    );
    let (tools, t) = project(&g, "tools", Family::Python);
    assert_eq!(t.kind, "requirements");
    let click = dep(&g, tools, "click");
    assert_eq!(click.version.as_deref(), Some("8.1.7"));
    assert_eq!(
        g.packages[click.package.unwrap() as usize].integrity.as_deref(),
        Some("sha256:click")
    );
    assert_eq!(dep(&g, tools, "black").scope, DepScope::Dev);
    assert_eq!(
        dep(&g, tools, "api").internal,
        Some(api),
        "an editable path requirement"
    );
}

#[test]
fn cargo_workspace_and_lockfile() {
    let g = graph();
    let (core, c) = project(&g, "crates/core", Family::Rust);
    let (cli, _) = project(&g, "crates/cli", Family::Rust);
    assert_eq!(c.licence.as_deref(), Some("MIT OR Apache-2.0"));
    let serde = dep(&g, core, "serde");
    assert_eq!(serde.version.as_deref(), Some("1.0.200"));
    assert_eq!(
        g.packages[serde.package.unwrap() as usize].integrity.as_deref(),
        Some("serdesum")
    );
    assert_eq!(
        dep(&g, core, "anyhow").requirement,
        "1.0",
        "inherited from the workspace table"
    );
    assert_eq!(dep(&g, core, "anyhow").version.as_deref(), Some("1.0.80"));
    assert_eq!(dep(&g, core, "serde_json").scope, DepScope::Dev);
    assert_eq!(dep(&g, cli, "core").internal, Some(core));
    let trans: Vec<&str> = g
        .deps_of(cli)
        .filter(|d| !d.direct)
        .map(|d| d.name.as_str())
        .collect();
    assert_eq!(trans, ["clap_builder"]);
    assert_eq!(
        targets(&g, core),
        [("core".to_string(), "library"), ("it".into(), "test")]
    );
    assert_eq!(targets(&g, cli), [("cli".to_string(), "binary")]);
}

#[test]
fn go_maven_gradle() {
    let g = graph();
    let (svc, _) = project(&g, "go", Family::Go);
    let e = dep(&g, svc, "github.com/pkg/errors");
    assert!(e.direct);
    assert_eq!(e.version.as_deref(), Some("v0.9.1"));
    assert_eq!(
        g.packages[e.package.unwrap() as usize].integrity.as_deref(),
        Some("h1:errsum=")
    );
    assert!(
        !dep(&g, svc, "golang.org/x/sync").direct,
        "an indirect requirement"
    );
    assert_eq!(
        targets(&g, svc),
        [
            ("example.com/svc/cmd/svc".to_string(), "binary"),
            ("example.com/svc/internal/store".into(), "library"),
            ("example.com/svc/internal/store (tests)".into(), "test")
        ]
    );
    let (billing, b) = project(&g, "java", Family::Jvm);
    assert_eq!(
        (b.version.as_deref(), b.licence.as_deref()),
        (Some("1.2.0"), Some("Apache-2.0"))
    );
    assert_eq!(
        dep(&g, billing, "com.google.guava:guava").version.as_deref(),
        Some("33.0.0-jre")
    );
    assert_eq!(
        dep(&g, billing, "org.junit.jupiter:junit-jupiter").scope,
        DepScope::Test
    );
    assert_eq!(
        targets(&g, billing),
        [
            ("billing".to_string(), "library"),
            ("billing (tests)".into(), "test")
        ]
    );
    let (app, _) = project(&g, "android/app", Family::Jvm);
    let (lib, _) = project(&g, "android/lib", Family::Jvm);
    assert_eq!(dep(&g, app, "lib").internal, Some(lib));
    assert_eq!(
        dep(&g, app, "com.squareup.okhttp3:okhttp").version.as_deref(),
        Some("4.12.0")
    );
    assert_eq!(
        dep(&g, app, "org.jetbrains.kotlinx:kotlinx-coroutines-core")
            .version
            .as_deref(),
        Some("1.8.0"),
        "from the version catalogue"
    );
    assert_eq!(dep(&g, app, "junit:junit").scope, DepScope::Test);
    let okio = dep(&g, app, "com.squareup.okio:okio");
    assert!(!okio.direct);
    assert_eq!(okio.version.as_deref(), Some("3.6.0"));
    assert_eq!(targets(&g, app), [("app".to_string(), "binary")]);
}

#[test]
fn native_dotnet_bazel() {
    let g = graph();
    let (engine, e) = project(&g, "native", Family::Native);
    assert_eq!(e.version.as_deref(), Some("2.1"));
    for eco in ["cmake", "conan", "vcpkg"] {
        assert!(
            e.ecosystems.contains(&eco.to_string()),
            "{eco} in {:?}",
            e.ecosystems
        );
    }
    assert_eq!(dep(&g, engine, "ZLIB").requirement, "1.2");
    assert_eq!(dep(&g, engine, "fmt").version.as_deref(), Some("10.2.1"));
    assert_eq!(dep(&g, engine, "cmake").scope, DepScope::Build);
    assert_eq!(dep(&g, engine, "gtest").scope, DepScope::Build);
    assert!(g.deps_of(engine).any(|d| d.name == "boost-asio"));
    assert_eq!(
        targets(&g, engine),
        [
            ("engine".to_string(), "library"),
            ("engine_test".into(), "test"),
            ("enginecli".into(), "binary")
        ]
    );
    let idx = |n: &str| g.targets.iter().position(|t| t.name == n).unwrap() as u32;
    assert!(g.target_deps.contains(&(idx("enginecli"), idx("engine"))));
    let (app, _) = project(&g, "dotnet/App", Family::Dotnet);
    let (lib, l) = project(&g, "dotnet/Lib", Family::Dotnet);
    assert_eq!(l.licence.as_deref(), Some("MIT"));
    assert_eq!(dep(&g, app, "Lib").internal, Some(lib), "a project reference");
    let s = dep(&g, app, "Serilog");
    assert_eq!(s.version.as_deref(), Some("3.1.1"), "a central package version");
    assert_eq!(
        g.packages[s.package.unwrap() as usize].integrity.as_deref(),
        Some("serilogsum")
    );
    assert_eq!(targets(&g, app), [("App".to_string(), "binary")]);
    assert_eq!(dep(&g, lib, "Newtonsoft.Json").version.as_deref(), Some("13.0.3"));
    let (bz, _) = project(&g, "bazel", Family::Bazel);
    assert_eq!(dep(&g, bz, "rules_cc").version.as_deref(), Some("0.0.9"));
    assert_eq!(dep(&g, bz, "googletest").scope, DepScope::Dev);
    assert_eq!(
        targets(&g, bz),
        [
            ("//app:app".to_string(), "binary"),
            ("//app:app_test".into(), "test"),
            ("//lib:lib".into(), "library")
        ]
    );
    assert!(
        g.target_deps.contains(&(idx("//app:app"), idx("//lib:lib"))),
        "labels are relative to the Bazel root: {:?}",
        g.target_deps
    );
}

#[test]
fn visibility_licences_and_configuration() {
    let g = graph();
    let kinds: Vec<(&str, &str, Vec<&str>)> = g
        .visibility
        .iter()
        .map(|v| {
            (
                v.kind.as_str(),
                v.subject.as_str(),
                v.targets.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert!(
        kinds.contains(&("ts_references", "packages/web", vec!["packages/ui"])),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&(
            "java_exports",
            "com.acme.billing",
            vec!["com.acme.billing.api", "com.acme.billing.spi to com.acme.plugins"]
        )),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("java_requires", "com.acme.billing", vec!["com.google.common"])),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("import_layers", "", vec!["api.web", "api.domain", "api.store"])),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("bazel_visibility", "//lib:lib", vec!["//app:__pkg__"])),
        "{kinds:?}"
    );
    let (root, r) = project(&g, "", Family::Js);
    assert_eq!(
        (r.licence.as_deref(), r.licence_source.as_deref()),
        (Some("MIT"), Some("LICENSE"))
    );
    let (api, _) = project(&g, "services/api", Family::Python);
    assert_eq!(
        g.projects[api as usize].licence.as_deref(),
        Some("MIT"),
        "inherited from the root licence file"
    );
    assert_eq!(g.licence_of("services/api/api/main.py"), Some("MIT"));
    let _ = root;
    let keys: Vec<(&str, &str, &str)> = g
        .config_keys
        .iter()
        .map(|k| (k.key.as_str(), k.kind.as_str(), k.schema.as_str()))
        .collect();
    for want in [
        ("CARGO_TERM_COLOR", "env", "github_actions"),
        ("jobs.build", "job", "github_actions"),
        ("RUST_LOG", "env", "github_actions"),
        ("services.web", "service", "compose"),
        ("DATABASE_URL", "env", "compose"),
        ("PORT", "env", "compose"),
        ("PORT", "env", "dockerfile"),
        ("PROFILE", "arg", "dockerfile"),
        ("Deployment/api", "resource", "kubernetes"),
        ("DATABASE_URL", "env", "kubernetes"),
        ("FEATURE_FLAGS", "env", "kubernetes"),
        ("region", "variable", "terraform"),
        ("aws_s3_bucket.assets", "resource", "terraform"),
        ("API_KEY", "env", "dotenv"),
        ("SENTRY_DSN", "env", "dotenv"),
        ("spring.datasource.url", "setting", "spring"),
    ] {
        assert!(keys.contains(&want), "{want:?} in {keys:?}");
    }
    assert!(
        !g.config_keys.iter().any(|k| k.key.contains("postgres")),
        "values are never kept"
    );
}

/// Exit criterion (fixtures): every package a lockfile resolves appears, with that version, among the
/// dependencies of the projects it covers.
#[test]
fn dependency_lists_match_the_lockfiles() {
    let g = graph();
    for (lockfile, fam) in &g.lockfiles {
        if lockfile.ends_with("go.sum") {
            continue;
        }
        let dir = util::dir_of(lockfile);
        let covered: Vec<u32> = (0..g.projects.len() as u32)
            .filter(|&p| {
                let pr = &g.projects[p as usize];
                pr.family == *fam
                    && (dir.is_empty() || pr.root == dir || pr.root.starts_with(&format!("{dir}/")))
            })
            .collect();
        let listed: std::collections::BTreeSet<(String, String)> = g
            .dependencies
            .iter()
            .filter(|d| covered.contains(&d.project))
            .filter_map(|d| Some((d.name.clone(), d.version.clone()?)))
            .collect();
        let locked: Vec<(String, String)> = g
            .packages
            .iter()
            .filter(|p| p.lockfile == *lockfile)
            .map(|p| (p.name.clone(), p.version.clone()))
            .collect();
        assert!(!locked.is_empty(), "{lockfile}: no packages");
        for l in &locked {
            assert!(listed.contains(l), "{lockfile}: {l:?} not among {listed:?}");
        }
    }
}

#[test]
fn overrides_add_rename_and_exclude_roots() {
    let files = fixture();
    let paths: Vec<String> = files.iter().map(|(p, _)| p.to_string()).collect();
    let contents: BTreeMap<String, Vec<u8>> = files
        .iter()
        .filter(|(p, _)| is_project_file(p))
        .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
        .collect();
    let o = Overrides {
        roots: vec![
            RootOverride {
                path: "infra".into(),
                name: "infrastructure".into(),
            },
            RootOverride {
                path: "go".into(),
                name: "svc".into(),
            },
        ],
        exclude: vec!["bazel".into()],
    };
    let g = analyse(&paths, &contents, &o);
    let infra = g.find("infrastructure");
    assert_eq!(infra.len(), 1);
    assert_eq!(g.project_of("infra/main.tf"), Some(infra[0]));
    assert_eq!(g.find("svc").len(), 1, "a renamed root");
    assert!(
        g.projects.iter().all(|p| p.family != Family::Bazel),
        "an excluded root"
    );
}

#[test]
fn bad_files_warn_without_content() {
    let paths = vec![
        "package.json".to_string(),
        "Cargo.toml".to_string(),
        "pom.xml".to_string(),
    ];
    let mut c = BTreeMap::new();
    c.insert("package.json".to_string(), b"{ \"name\": SECRET_TOKEN".to_vec());
    c.insert(
        "Cargo.toml".to_string(),
        b"[package\nname = SECRET_TOKEN".to_vec(),
    );
    c.insert(
        "pom.xml".to_string(),
        b"<project><a>SECRET_TOKEN</b></project>".to_vec(),
    );
    let g = analyse(&paths, &c, &Overrides::default());
    assert_eq!(g.warnings.len(), 3, "{:?}", g.warnings);
    assert!(
        g.warnings.iter().all(|w| !w.contains("SECRET_TOKEN")),
        "{:?}",
        g.warnings
    );
}

fn analyse_files(files: &[(&str, &str)]) -> ProjectGraph {
    let paths: Vec<String> = files.iter().map(|(p, _)| p.to_string()).collect();
    let contents: BTreeMap<String, Vec<u8>> = files
        .iter()
        .filter(|(p, _)| is_project_file(p))
        .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
        .collect();
    analyse(&paths, &contents, &Overrides::default())
}

#[test]
fn pnpm_and_yarn_lockfiles() {
    let pnpm = analyse_files(&[
        ("pnpm-workspace.yaml", "packages:\n  - 'apps/*'\n"),
        ("package.json", r#"{ "name": "root", "private": true }"#),
        (
            "apps/site/package.json",
            r#"{ "name": "site", "dependencies": { "lodash": "^4.17.0" } }"#,
        ),
        (
            "pnpm-lock.yaml",
            "lockfileVersion: '9.0'\nimporters:\n  .: {}\n  apps/site:\n    dependencies:\n      lodash:\n        specifier: ^4.17.0\n        version: 4.17.21\npackages:\n  lodash@4.17.21:\n    resolution: {integrity: sha512-lodash}\n  lodash.merge@4.6.2:\n    resolution: {integrity: sha512-lm}\nsnapshots:\n  lodash@4.17.21:\n    dependencies:\n      lodash.merge: 4.6.2\n  lodash.merge@4.6.2: {}\n",
        ),
    ]);
    let site = pnpm.find("site")[0];
    let l = pnpm.deps_of(site).find(|d| d.name == "lodash").unwrap();
    assert_eq!(l.version.as_deref(), Some("4.17.21"));
    assert_eq!(
        pnpm.packages[l.package.unwrap() as usize].integrity.as_deref(),
        Some("sha512-lodash")
    );
    assert!(pnpm.deps_of(site).any(|d| d.name == "lodash.merge" && !d.direct));
    assert_eq!(pnpm.projects[site as usize].workspace, Some(pnpm.find("root")[0]));
    assert!(
        pnpm.projects[site as usize]
            .ecosystems
            .contains(&"pnpm".to_string())
    );

    let yarn1 = analyse_files(&[
        (
            "package.json",
            r#"{ "name": "y", "dependencies": { "chalk": "^4.0.0" } }"#,
        ),
        (
            "yarn.lock",
            "# yarn lockfile v1\n\n\nchalk@^4.0.0, chalk@^4.1.0:\n  version \"4.1.2\"\n  resolved \"https://registry.yarnpkg.com/chalk/-/chalk-4.1.2.tgz\"\n  integrity sha512-chalk\n  dependencies:\n    supports-color \"^7.1.0\"\n\nsupports-color@^7.1.0:\n  version \"7.2.0\"\n  integrity sha512-sc\n",
        ),
    ]);
    let y = yarn1.find("y")[0];
    assert_eq!(
        yarn1
            .deps_of(y)
            .find(|d| d.name == "chalk")
            .unwrap()
            .version
            .as_deref(),
        Some("4.1.2")
    );
    assert!(
        yarn1
            .deps_of(y)
            .any(|d| d.name == "supports-color" && d.version.as_deref() == Some("7.2.0"))
    );

    let berry = analyse_files(&[
        (
            "package.json",
            r#"{ "name": "b", "dependencies": { "ms": "^2.1.0" } }"#,
        ),
        (
            "yarn.lock",
            "__metadata:\n  version: 8\n\n\"b@workspace:.\":\n  version: 0.0.0-use.local\n  resolution: \"b@workspace:.\"\n  linkType: soft\n\n\"ms@npm:^2.1.0\":\n  version: 2.1.3\n  resolution: \"ms@npm:2.1.3\"\n  checksum: msum\n  linkType: hard\n",
        ),
    ]);
    let bp = berry.find("b")[0];
    let ms = berry.deps_of(bp).find(|d| d.name == "ms").unwrap();
    assert_eq!(ms.version.as_deref(), Some("2.1.3"));
    assert_eq!(
        berry.packages[ms.package.unwrap() as usize].integrity.as_deref(),
        Some("msum")
    );

    let v1 = analyse_files(&[
        (
            "package.json",
            r#"{ "name": "old", "dependencies": { "a": "^1.0.0" } }"#,
        ),
        (
            "package-lock.json",
            r#"{ "lockfileVersion": 1, "dependencies": { "a": { "version": "1.2.0", "integrity": "sha1-a", "requires": { "b": "^2.0.0" } }, "b": { "version": "2.0.1" } } }"#,
        ),
    ]);
    let o = v1.find("old")[0];
    assert_eq!(
        v1.deps_of(o).find(|d| d.name == "a").unwrap().version.as_deref(),
        Some("1.2.0")
    );
    assert!(v1.deps_of(o).any(|d| d.name == "b" && !d.direct));
}

#[test]
fn poetry_pipenv_setuptools() {
    let poetry = analyse_files(&[
        (
            "pyproject.toml",
            "[tool.poetry]\nname = \"svc\"\nversion = \"1.0.0\"\nlicense = \"BSD-3-Clause\"\n\n[tool.poetry.dependencies]\npython = \"^3.11\"\nhttpx = \"^0.27\"\nlocal-lib = { path = \"../lib\" }\n\n[tool.poetry.group.dev.dependencies]\nmypy = \"^1.9\"\n",
        ),
        (
            "poetry.lock",
            "[[package]]\nname = \"httpx\"\nversion = \"0.27.0\"\n\n[package.dependencies]\nanyio = \"*\"\n\n[[package]]\nname = \"anyio\"\nversion = \"4.3.0\"\n\n[[package]]\nname = \"mypy\"\nversion = \"1.9.0\"\n",
        ),
    ]);
    let s = poetry.find("svc")[0];
    let pr = &poetry.projects[s as usize];
    assert_eq!(
        (pr.licence.as_deref(), pr.version.as_deref()),
        (Some("BSD-3-Clause"), Some("1.0.0"))
    );
    assert!(pr.ecosystems.contains(&"poetry".to_string()));
    assert!(!poetry.deps_of(s).any(|d| d.name == "python"));
    assert_eq!(
        poetry
            .deps_of(s)
            .find(|d| d.name == "httpx")
            .unwrap()
            .version
            .as_deref(),
        Some("0.27.0")
    );
    assert_eq!(
        poetry.deps_of(s).find(|d| d.name == "mypy").unwrap().scope,
        DepScope::Dev
    );
    assert!(poetry.deps_of(s).any(|d| d.name == "anyio" && !d.direct));

    let pipenv = analyse_files(&[
        (
            "Pipfile",
            "[packages]\nflask = \"*\"\n\n[dev-packages]\npytest = \"*\"\n",
        ),
        (
            "Pipfile.lock",
            r#"{ "default": { "flask": { "version": "==3.0.2", "hashes": ["sha256:flask"] }, "werkzeug": { "version": "==3.0.1" } }, "develop": { "pytest": { "version": "==8.1.1" } } }"#,
        ),
    ]);
    let p = 0;
    let flask = pipenv.deps_of(p).find(|d| d.name == "flask").unwrap();
    assert_eq!(flask.version.as_deref(), Some("3.0.2"));
    assert_eq!(
        pipenv.packages[flask.package.unwrap() as usize]
            .integrity
            .as_deref(),
        Some("sha256:flask")
    );
    assert!(pipenv.deps_of(p).any(|d| d.name == "werkzeug" && !d.direct));

    let st = analyse_files(&[
        (
            "setup.cfg",
            "[metadata]\nname = tool\nversion = 2.0\nlicense = MIT\n\n[options]\ninstall_requires =\n    attrs>=23\n    pyyaml\n\n[options.extras_require]\nfast = ujson\n\n[options.entry_points]\nconsole_scripts =\n    tool = tool.cli:main\n\n[importlinter:contract:1]\nname = no db in web\ntype = forbidden\nsource_modules =\n    tool.web\nforbidden_modules =\n    tool.db\n",
        ),
        (
            "legacy/setup.py",
            "from setuptools import setup\nsetup(\n    name=\"legacy\",\n    version=\"0.1\",\n    install_requires=[\"six>=1.0\", 'requests'],\n)\n",
        ),
    ]);
    let t = st.find("tool")[0];
    assert_eq!(st.projects[t as usize].licence.as_deref(), Some("MIT"));
    let names: Vec<&str> = st.deps_of(t).map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["attrs", "pyyaml", "ujson"]);
    assert!(
        st.targets
            .iter()
            .any(|x| x.name == "tool" && x.kind == TargetKind::Binary)
    );
    assert!(
        st.visibility
            .iter()
            .any(|v| v.kind == "import_forbidden" && v.subject == "tool.web" && v.targets == ["tool.db"])
    );
    let l = st.find("legacy")[0];
    let ld: Vec<(&str, &str, u32)> = st
        .deps_of(l)
        .map(|d| (d.name.as_str(), d.requirement.as_str(), d.line))
        .collect();
    assert_eq!(ld, [("requests", "", 5), ("six", ">=1.0", 5)]);
}

#[test]
fn more_native_dotnet_bazel_and_config_formats() {
    let g = analyse_files(&[
        (
            "conanfile.py",
            "from conan import ConanFile\nclass Pkg(ConanFile):\n    name = \"pkg\"\n    version = \"1.0\"\n    license = \"Zlib\"\n    def requirements(self):\n        self.requires(\"zlib/1.3.1\")\n        self.test_requires(\"gtest/1.14.0\")\n",
        ),
        (
            "legacy/packages.config",
            "<?xml version=\"1.0\"?><packages><package id=\"jQuery\" version=\"3.7.1\" targetFramework=\"net48\" /></packages>",
        ),
        (
            "WORKSPACE",
            "workspace(name = \"old_ws\")\nhttp_archive(\n    name = \"rules_python\",\n    strip_prefix = \"rules_python-0.31.0\",\n)\n",
        ),
        (
            ".gitlab-ci.yml",
            "stages: [test]\nvariables:\n  DEPLOY_ENV: staging\nunit:\n  stage: test\n  script: [make]\n",
        ),
        (
            "svc/src/main/resources/application.properties",
            "# app\nserver.port=8080\nspring.application.name: svc\n",
        ),
        (
            "web/appsettings.json",
            "{ \"Logging\": { \"LogLevel\": { \"Default\": \"Information\" } }, \"AllowedHosts\": \"*\" }",
        ),
    ]);
    let pkg = g.find("pkg")[0];
    assert_eq!(g.projects[pkg as usize].licence.as_deref(), Some("Zlib"));
    assert_eq!(
        g.deps_of(pkg)
            .find(|d| d.name == "zlib")
            .unwrap()
            .version
            .as_deref(),
        Some("1.3.1")
    );
    assert_eq!(
        g.deps_of(pkg).find(|d| d.name == "gtest").unwrap().scope,
        DepScope::Test
    );
    let jq = g.dependencies.iter().find(|d| d.name == "jQuery").unwrap();
    assert_eq!(jq.version.as_deref(), Some("3.7.1"));
    assert!(g.find("old_ws").len() == 1 && g.dependencies.iter().any(|d| d.name == "rules_python"));
    let keys: Vec<&str> = g.config_keys.iter().map(|k| k.key.as_str()).collect();
    for k in [
        "DEPLOY_ENV",
        "jobs.unit",
        "server.port",
        "spring.application.name",
        "Logging:LogLevel:Default",
        "AllowedHosts",
    ] {
        assert!(keys.contains(&k), "{k} in {keys:?}");
    }
}
