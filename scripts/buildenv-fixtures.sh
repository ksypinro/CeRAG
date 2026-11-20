#!/bin/sh
# Small fixture projects for the environment-setup evaluation (BP-35, EVAL-080): one per Tier 1
# ecosystem that has no public repository in the held-out set here. Each is a Git repository with
# one passing test and no dependencies, so it validates offline when its toolchain is installed.
# Usage: scripts/buildenv-fixtures.sh OUTDIR
set -eu
out=${1:?usage: $0 OUTDIR}
mk() { mkdir -p "$out/$1"; cd "$out/$1"; }
commit() { git init -q; git add -A; git -c user.name=fixture -c user.email=fixture@example.invalid -c commit.gpgsign=false commit -qm "fixture"; cd - >/dev/null; }

mk rust-hello
printf '[package]\nname = "hello"\nversion = "0.1.0"\nedition = "2021"\n' > Cargo.toml
printf 'version = 4\n\n[[package]]\nname = "hello"\nversion = "0.1.0"\n' > Cargo.lock
mkdir -p src
printf 'pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(2, 2), 4);\n    }\n}\n' > src/lib.rs
commit

mk js-hello
printf '{\n  "name": "hello",\n  "version": "1.0.0",\n  "scripts": { "test": "node --test" }\n}\n' > package.json
printf '{\n  "name": "hello",\n  "version": "1.0.0",\n  "lockfileVersion": 3,\n  "requires": true,\n  "packages": { "": { "name": "hello", "version": "1.0.0" } }\n}\n' > package-lock.json
printf 'exports.add = (a, b) => a + b;\n' > index.js
printf "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('./index.js');\ntest('adds', () => assert.strictEqual(add(2, 2), 4));\n" > index.test.js
commit

mk go-hello
printf 'module example.com/hello\n\ngo 1.22\n' > go.mod
printf 'package hello\n\nfunc Add(a, b int) int { return a + b }\n' > hello.go
printf 'package hello\n\nimport "testing"\n\nfunc TestAdd(t *testing.T) {\n\tif Add(2, 2) != 4 {\n\t\tt.Fatal("add")\n\t}\n}\n' > hello_test.go
commit

mk java-hello
printf '<project xmlns="http://maven.apache.org/POM/4.0.0">\n  <modelVersion>4.0.0</modelVersion>\n  <groupId>example</groupId>\n  <artifactId>hello</artifactId>\n  <version>1.0</version>\n</project>\n' > pom.xml
mkdir -p src/main/java/example
printf 'package example;\n\npublic class Hello {\n    public static int add(int a, int b) { return a + b; }\n}\n' > src/main/java/example/Hello.java
commit
echo "fixtures in $out"
