.PHONY: dev test test-pg test-corpus fuzz lint deny

PG_CONTAINER := signxline-test-pg
PG_PORT ?= 55432
PG_URL := postgres://postgres:signxline@127.0.0.1:$(PG_PORT)/postgres

FUZZ_TOOLCHAIN := nightly-2026-11-30
FUZZ_SECONDS ?= 60

# Run the server with the development configuration.
dev:
	cargo run -p signxline -- serve --config examples/dev.yaml

# Run all tests. PostgreSQL tests are skipped unless SIGNXLINE_TEST_PG_URL is set.
test:
	cargo test --workspace

# Run all tests, including PostgreSQL ones, against a throwaway postgres:15.
test-pg:
	@docker rm -f $(PG_CONTAINER) >/dev/null 2>&1 || true
	docker run --rm -d --name $(PG_CONTAINER) -e POSTGRES_PASSWORD=signxline \
		-p 127.0.0.1:$(PG_PORT):5432 postgres:15
	@trap 'docker stop $(PG_CONTAINER) >/dev/null' EXIT; \
	until docker exec $(PG_CONTAINER) pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done; \
	SIGNXLINE_TEST_PG_URL=$(PG_URL) cargo test --workspace

# Fetch the PDFs of the corpus, check them and run them. Needs the network once.
# The files that are made in code run in `make test`.
test-corpus:
	bash scripts/fetch-pdf-corpus.sh --verify
	cargo test --release -p signxline-pdf --test corpus -- --ignored

# Fuzz each target of signxline-pdf for FUZZ_SECONDS. Needs this nightly toolchain
# and `cargo install --locked cargo-fuzz --version 0.13.2`, and a C++ compiler.
fuzz:
	cargo run -p signxline-pdf --example fuzz_seeds
	cd crates/signxline-pdf && for target in read anchor rewrite; do \
		cargo +$(FUZZ_TOOLCHAIN) fuzz run $$target -- \
			-max_total_time=$(FUZZ_SECONDS) -timeout=60 || exit 1; \
	done

lint:
	cargo fmt --check
	cargo clippy --workspace --all-targets -- -D warnings

deny:
	cargo deny check
