# Local equivalents of the CI checks. `make check` runs everything a pull request must pass.
export PATH := /opt/homebrew/opt/rustup/bin:$(PATH)

.PHONY: check ci ci-quick hooks fmt lint test python deny reproducible bench

check: fmt lint test python deny

# Local CI: every job of .github/workflows (hosted CI is disabled). See scripts/ci-local.sh.
ci:
	scripts/ci-local.sh

# The fast jobs only, for iterating.
ci-quick:
	scripts/ci-local.sh rust python supply-chain

# The pre-push hook that runs local CI before a push.
hooks:
	scripts/install-hooks.sh

fmt:
	cargo fmt --all --check

lint:
	cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

test:
	cargo test --workspace --locked

python:
	PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests

deny:
	cargo deny check advisories bans licenses sources

reproducible:
	scripts/check-reproducible.sh

bench:
	cargo bench -p cerag-core
