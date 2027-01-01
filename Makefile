.PHONY: dev test test-pg test-s3 test-convert test-corpus test-corpus-pdf test-corpus-complete test-validators fuzz conformance conformance-prepare conformance-test conformance-selftest conformance-matrix \
	lint deny api api-spec api-check desktop-lint desktop-test desktop-deny \
	desktop-dev desktop-page desktop-notices desktop-package desktop-start-test \
	desktop-update-test signing-ui signing-ui-lint signing-ui-test signing-ui-size signing-ui-e2e signing-ui-speed signing-ui-deny

PG_CONTAINER := signxline-test-pg
PG_PORT ?= 55432
PG_URL := postgres://postgres:signxline@127.0.0.1:$(PG_PORT)/postgres

# SeaweedFS (Apache-2.0), pinned by digest. MinIO publishes no community
# images since October 2025. Also in .github/workflows/ci.yml, job test-s3.
S3_IMAGE := docker.io/chrislusf/seaweedfs:4.57@sha256:ac75168c58bd25cb9a01ae7e41647373c53a20894ed5696f3aa2d17f12a29e6f
S3_CONTAINER := signxline-test-s3
S3_PORT ?= 58333
S3_KEY := signxline
S3_SECRET := signxline-test-secret
S3_BUCKET := signxline-test

# Gotenberg (MIT; LibreOffice and Chromium inside it), and Caddy (Apache-2.0),
# which only passes requests on. Both run as processes of their own, in tests only.
CONVERT_IMAGE := docker.io/gotenberg/gotenberg:9.16.0@sha256:bb1516dc41ef6cfdea4a38101db56613d21238c6e7bd4cc0066c054a83634c1d
CONVERT_PROXY_IMAGE := docker.io/library/caddy:2.11.9-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0
CONVERT_NAME := signxline-test-convert
CONVERT_PORT ?= 53000
CONVERT_OPEN_PORT ?= 53001
CONVERT_HOST_PORT ?= 53002
CONVERT_CLEAN := docker rm -f $(CONVERT_NAME) $(CONVERT_NAME)-proxy $(CONVERT_NAME)-open $(CONVERT_NAME)-host >/dev/null 2>&1; \
	docker network rm $(CONVERT_NAME) >/dev/null 2>&1

FUZZ_TOOLCHAIN := nightly-2026-11-30
FUZZ_SECONDS ?= 60

# Run the server with the development configuration. The first run creates a
# master key in data/master.key; every run applies migrations, then serves.
dev:
	@mkdir -p data
	@if [ ! -f data/master.key ]; then \
		(umask 077; cargo run -q -p signxline -- keys generate-master > data/master.key); \
	fi
	cargo run -q -p signxline -- --config examples/dev.yaml migrate
	cargo run -q -p signxline -- --config examples/dev.yaml serve

# Run all tests. Those that need PostgreSQL, S3 or Gotenberg skip themselves unless
# their variable is set. They count as passed and cargo hides what they print, so the
# last lines say which were skipped.
test:
	cargo test --workspace
	cargo test --locked -p signxline-seal --no-default-features
	@need() { [ -n "$$1" ] || echo "SKIPPED, but counted as passed: the tests that need $$2 (run make $$3)"; }; \
	need "$$SIGNXLINE_TEST_PG_URL" PostgreSQL test-pg; \
	need "$$SIGNXLINE_TEST_S3_ENDPOINT" S3 test-s3; \
	need "$$SIGNXLINE_TEST_GOTENBERG_URL" Gotenberg test-convert

# Run all tests, including PostgreSQL ones, against a throwaway postgres:15.
test-pg:
	@docker rm -f $(PG_CONTAINER) >/dev/null 2>&1 || true
	docker run --rm -d --name $(PG_CONTAINER) -e POSTGRES_PASSWORD=signxline \
		-p 127.0.0.1:$(PG_PORT):5432 docker.io/library/postgres:15
	@trap 'docker stop $(PG_CONTAINER) >/dev/null' EXIT; \
	until docker exec $(PG_CONTAINER) pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done; \
	SIGNXLINE_TEST_PG_URL=$(PG_URL) cargo test --workspace

# Run the blob tests, including S3 ones, against a throwaway SeaweedFS.
test-s3:
	@docker rm -f $(S3_CONTAINER) >/dev/null 2>&1 || true
	docker run --rm -d --name $(S3_CONTAINER) -e AWS_ACCESS_KEY_ID=$(S3_KEY) \
		-e AWS_SECRET_ACCESS_KEY=$(S3_SECRET) -p 127.0.0.1:$(S3_PORT):8333 $(S3_IMAGE)
	@trap 'docker rm -f $(S3_CONTAINER) >/dev/null' EXIT; \
	until curl -sf -o /dev/null http://127.0.0.1:$(S3_PORT)/healthz; do sleep 1; done; \
	curl -sf -o /dev/null --aws-sigv4 aws:amz:us-east-1:s3 --user $(S3_KEY):$(S3_SECRET) \
		-X PUT http://127.0.0.1:$(S3_PORT)/$(S3_BUCKET); \
	SIGNXLINE_TEST_S3_ENDPOINT=http://127.0.0.1:$(S3_PORT) SIGNXLINE_TEST_S3_BUCKET=$(S3_BUCKET) \
	SIGNXLINE_TEST_S3_ACCESS_KEY_ID=$(S3_KEY) SIGNXLINE_TEST_S3_SECRET_ACCESS_KEY=$(S3_SECRET) \
	cargo test -p signxline-store --test blobs

# Run the conversion tests against two throwaway Gotenbergs. The first is on a
# network without a way out, as signxline needs it run; such a network
# publishes no port, so a proxy that is on it and on the default one does. The
# second is on the default network and shows what the first is kept from.
# `host.docker.internal` is this machine, where a test listens. An internal
# network still has an address of the Docker host, its gateway, unless it is
# `isolated` (Docker 28); `-host` is a service there that must stay out of reach.
test-convert:
	@$(CONVERT_CLEAN) || true
	@trap '$(CONVERT_CLEAN)' EXIT; set -e; \
	docker network create --internal -o com.docker.network.bridge.gateway_mode_ipv4=isolated \
		$(CONVERT_NAME) >/dev/null; \
	docker run -d --name $(CONVERT_NAME)-host --network host $(CONVERT_PROXY_IMAGE) \
		caddy respond --listen :$(CONVERT_HOST_PORT) --header 'Content-Type: text/css' \
		'p { color: red }' >/dev/null; \
	gateway() { docker network inspect -f '{{(index .IPAM.Config 0).Subnet}}' $$1 | sed 's|0/.*|1|'; }; \
	docker run -d --name $(CONVERT_NAME) --network $(CONVERT_NAME) \
		--add-host host.docker.internal:host-gateway $(CONVERT_IMAGE) >/dev/null; \
	docker create --name $(CONVERT_NAME)-proxy -p 127.0.0.1:$(CONVERT_PORT):3000 \
		$(CONVERT_PROXY_IMAGE) caddy reverse-proxy --from http://:3000 --to $(CONVERT_NAME):3000 >/dev/null; \
	docker network connect $(CONVERT_NAME) $(CONVERT_NAME)-proxy; \
	docker start $(CONVERT_NAME)-proxy >/dev/null; \
	docker run -d --name $(CONVERT_NAME)-open -p 127.0.0.1:$(CONVERT_OPEN_PORT):3000 \
		--add-host host.docker.internal:host-gateway $(CONVERT_IMAGE) >/dev/null; \
	for port in $(CONVERT_PORT) $(CONVERT_OPEN_PORT); do \
		curl -sf -o /dev/null --retry 60 --retry-delay 1 --retry-all-errors \
			http://127.0.0.1:$$port/health; \
	done; \
	SIGNXLINE_TEST_GOTENBERG_URL=http://127.0.0.1:$(CONVERT_PORT) \
	SIGNXLINE_TEST_GOTENBERG_OPEN_URL=http://127.0.0.1:$(CONVERT_OPEN_PORT) \
	SIGNXLINE_TEST_GOTENBERG_HOST=http://$$(gateway $(CONVERT_NAME)):$(CONVERT_HOST_PORT) \
	SIGNXLINE_TEST_GOTENBERG_OPEN_HOST=http://$$(gateway bridge):$(CONVERT_HOST_PORT) \
	cargo test -p signxline-convert --test gotenberg -p signxline --test convert -- --nocapture \
	|| { for name in open host; do docker logs --tail 30 $(CONVERT_NAME)-$$name; done; exit 1; }

# Fetch the PDFs of the corpus, check them and run them. Needs the network once.
# The files that are made in code run in `make test`.
# CI runs its two parts side by side.
test-corpus: test-corpus-pdf test-corpus-complete

test-corpus-pdf:
	bash scripts/fetch-pdf-corpus.sh --verify
	cargo test --release -p signxline-pdf --test corpus -- --ignored

test-corpus-complete: console
	bash scripts/fetch-pdf-corpus.sh --verify
	cargo test --release -p signxline-api --test complete fetched_corpus_completes -- --ignored

# Seal test files and judge them with pyHanko, EU DSS and veraPDF, in containers
# without a network. Building the images needs the network once.
test-validators: signing-ui
	cargo build --locked -p signxline
	SIGNXLINE_BIN="$(abspath $(or $(CARGO_TARGET_DIR),target))/debug/signxline" tests/validators/run-table.sh

# Fuzz each target of signxline-pdf, signxline-api and signxline-templates for FUZZ_SECONDS. Needs
# this nightly toolchain, `cargo install --locked cargo-fuzz --version 0.13.2`
# and a C++ compiler.
fuzz:
	cargo run -p signxline-pdf --example fuzz_seeds
	cd crates/signxline-pdf && for target in read anchor rewrite finish; do \
		cargo +$(FUZZ_TOOLCHAIN) fuzz run $$target -- \
			-max_total_time=$(FUZZ_SECONDS) -timeout=60 || exit 1; \
	done
	mkdir -p crates/signxline-api/fuzz/corpus/json
	cd crates/signxline-api && cargo +$(FUZZ_TOOLCHAIN) fuzz run json \
		fuzz/corpus/json tests/fixtures -- \
		-max_total_time=$(FUZZ_SECONDS) -timeout=60
	cd crates/signxline-templates && for target in template template_render; do \
		mkdir -p fuzz/corpus/$$target; \
		cargo +$(FUZZ_TOOLCHAIN) fuzz run $$target \
			fuzz/corpus/$$target ../../docs/template-format -- \
			-max_total_time=$(FUZZ_SECONDS) -timeout=60 || exit 1; \
	done

# Run DocuSign's example programs, unchanged, against the Docker image, cut off
# from the internet: `make conformance LANG=node SCENARIO=1`, or all without
# them. `conformance-prepare` comes first; it fetches the examples and builds
# the images, and must be repeated after a change of the server. Both need Node,
# and Docker 28 or Podman. `conformance-test` tests the harness itself.
#
# Every shell has a LANG of its own, so only one given to make counts.
CONFORMANCE := node tests/conformance/run.mjs
CONFORMANCE_ARGS = $(if $(filter command,$(firstword $(origin LANG))),--lang '$(LANG)') \
	$(if $(SCENARIO),--scenario '$(SCENARIO)')

.PHONY: conformance-identity
conformance-identity:
	$(CONFORMANCE) identity

conformance-prepare:
	$(CONFORMANCE) prepare $(CONFORMANCE_ARGS)

conformance:
	$(CONFORMANCE) run $(CONFORMANCE_ARGS) $(if $(JOBS),--jobs $(JOBS))

# Writes the table of docs/compat/matrix.md from the report of a full run.
REPORT = $(or $(CONFORMANCE_CACHE),tests/conformance/.cache)/report/report.json
conformance-matrix:
	node tests/conformance/lib/results.mjs matrix $(REPORT)

conformance-selftest:
	node tests/conformance/selftest.mjs

conformance-test:
	node --test tests/conformance/lib/*.test.mjs

lint:
	cargo fmt --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo clippy --locked -p signxline-seal --no-default-features --all-targets -- -D warnings

deny:
	cargo deny check

# The API contract (api/README.md). Fetches DocuSign's MIT-licensed spec at the
# pinned commit into api/.cache/, checks its SHA-256 against api/README.md,
# then writes api/esignature.yaml and the table of its field names (`api`) or
# compares them (`api-check`).
# Needs the network; not part of `make test` or CI.
API_SPEC_COMMIT := 858a3ae59b0edbc8beea4fa3a6d7fe803833dd68
API_SPEC_FILE := esignature.rest.swagger-v2.1.json
API_SPEC := api/.cache/$(API_SPEC_FILE)
API_NAMES := crates/signxline-api/src/contract_names.rs

$(API_SPEC):
	@mkdir -p api/.cache
	curl -fsSL -o $@.part \
		https://raw.githubusercontent.com/docusign/OpenAPI-Specifications/$(API_SPEC_COMMIT)/$(API_SPEC_FILE)
	mv $@.part $@

api-spec: $(API_SPEC)
	@want=$$(sed -n 's|^\([0-9a-f]\{64\}\)  $(API_SPEC)$$|\1|p' api/README.md); \
	have=$$(sha256sum $(API_SPEC) | cut -d' ' -f1); \
	if [ -n "$$want" ] && [ "$$want" = "$$have" ]; then echo "$(API_SPEC): OK"; \
	else echo "$(API_SPEC): SHA-256 does not match api/README.md" >&2; exit 1; fi

api: api-spec
	cargo run -q -p signxline-apitool -- extract --spec $(API_SPEC) \
		--operations api/operations.yaml --out api/esignature.yaml --names $(API_NAMES)

api-check: api-spec
	cargo run -q -p signxline-apitool -- check --spec $(API_SPEC) \
		--operations api/operations.yaml --contract api/esignature.yaml --names $(API_NAMES)

# The desktop app is a workspace of its own. Only the targets below need Node
# and, on Linux, the development packages of GTK and WebKitGTK.
DESKTOP := apps/desktop
DESKTOP_NPM := $(DESKTOP)/node_modules/.package-lock.json
DESKTOP_PAGE := $(DESKTOP)/dist/index.html
DESKTOP_MODULES := $(DESKTOP)/src-tauri/gen/page-modules.json
DESKTOP_PAGE_SOURCES := $(filter-out %.test.ts,$(wildcard $(DESKTOP)/src/*.* $(DESKTOP)/src/*/*.*)) \
	$(addprefix $(DESKTOP)/,index.html package.json tsconfig.json vite.config.ts)

# npm writes this file last, so an installation that broke off is repeated.
# After a change of package.json, `npm ci` checks that the lock file still fits.
$(DESKTOP_NPM): $(DESKTOP)/package-lock.json $(DESKTOP)/package.json
	cd $(DESKTOP) && npm ci --ignore-scripts --no-audit --no-fund
	touch $@

# Tauri puts the built page into the app at compile time, so it must exist first.
$(DESKTOP_PAGE): $(DESKTOP_NPM) $(DESKTOP_PAGE_SOURCES)
	cd $(DESKTOP) && npm run build

# The same build writes the list of the modules in the page. The page is built again
# if only the list is missing, for example because `gen` was deleted.
$(DESKTOP_MODULES): $(DESKTOP_PAGE)
	test -f $@ || (cd $(DESKTOP) && npm run build)
	touch $@

# What `cargo test` and `cargo clippy` in src-tauri need.
desktop-page: $(DESKTOP_MODULES)

desktop-lint: $(DESKTOP_NPM) $(DESKTOP_PAGE)
	cd $(DESKTOP)/src-tauri && cargo fmt --check
	cd $(DESKTOP)/src-tauri && cargo clippy --all-targets -- -D warnings
	cd $(DESKTOP)/src-tauri && cargo clippy --all-targets --features update-test -- -D warnings
	cd $(DESKTOP) && npm run check

# Give the test an absolute path before changing folders.
.PHONY: desktop-server-test
desktop-server-test: desktop-page
	bin="$$SIGNXLINE_BIN"; case "$$bin" in /*|"") ;; *) bin="$$PWD/$$bin" ;; esac; \
	cd $(DESKTOP)/src-tauri && SIGNXLINE_BIN="$$bin" cargo test --locked --test server -- --ignored

# A test of the licence texts reads the list of the modules. With the feature, the Rust
# tests show that the log has what `update-test.mjs` looks for.
desktop-test: $(DESKTOP_NPM) $(DESKTOP_MODULES)
	cd $(DESKTOP)/src-tauri && cargo test
	cd $(DESKTOP)/src-tauri && cargo test --features update-test
	cd $(DESKTOP) && npm run test
	cd $(DESKTOP) && node --test release/*.test.mjs

# All checks always run, so that one failure doesn't hide another.
desktop-deny:
	@status=0; \
	(cd $(DESKTOP)/src-tauri && cargo deny check) || status=1; \
	(cd $(DESKTOP) && node release/npm-licences.mjs package-lock.json) || status=1; \
	(cd $(DESKTOP) && node release/npm-licences.mjs release/signer/package-lock.json) || status=1; \
	exit $$status

# Run the desktop app with live reload of the page.
desktop-dev: $(DESKTOP_NPM)
	cd $(DESKTOP) && npm run tauri -- dev

# More arguments for `tauri build`, for example another --config.
DESKTOP_PACKAGE_ARGS ?=
# Emptied before each build, so that there is one package in it and no older one.
DESKTOP_DEB := $(DESKTOP)/src-tauri/target/release/bundle/deb

# Collect the licence texts that come with each package. cargo-about works offline, so
# all crates must be there before, also those of the other platforms.
#
# The page is always built first. `tauri build` builds it again from the same files, so
# the texts are those of the page in the package.
desktop-notices: $(DESKTOP_NPM)
	cd $(DESKTOP) && npm run build
	cd $(DESKTOP)/src-tauri && cargo fetch --locked
	cd $(DESKTOP) && node release/notices.mjs

# Make the packages of this platform. The path after --config is relative to the folder
# of the command.
desktop-package: desktop-notices
	rm -rf $(DESKTOP_DEB)
	cd $(DESKTOP) && npm run tauri -- build --config src-tauri/tauri.package.conf.json $(DESKTOP_PACKAGE_ARGS)
ifeq ($(shell uname -s),Linux)
	cd $(DESKTOP) && node release/clean-deb.mjs $(DESKTOP_DEB:$(DESKTOP)/%=%)/*.deb \
		|| { rm -rf ../../$(DESKTOP_DEB); exit 1; }
endif

# The app to start, relative to apps/desktop or absolute.
DESKTOP_EXECUTABLE ?= src-tauri/target/release/signxline-desktop

# On Linux, the app gets a screen of its own. Otherwise its window would open on the
# desktop of whoever runs this. GTK prefers Wayland, so that is switched off.
ifeq ($(shell uname -s),Linux)
DESKTOP_SCREEN := env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a
endif

# Start the built app and check that its page works. Then start it twice, and check that
# the second start ends by itself and the first one opens its file. Then start it with a
# file. On macOS it isn't started twice.
desktop-start-test:
	cd $(DESKTOP) && $(DESKTOP_SCREEN) node release/start-test.mjs "$(DESKTOP_EXECUTABLE)"
	cd $(DESKTOP) && $(DESKTOP_SCREEN) node release/open-test.mjs "$(DESKTOP_EXECUTABLE)"

# Build the app twice, install the first one, and let it update itself. On Linux it only
# has to find the new version. On Windows this installs signxline for the current user
# and removes it again, so it refuses to run if there is one.
desktop-update-test: desktop-notices
	cd $(DESKTOP) && $(DESKTOP_SCREEN) node release/update-test.mjs

# The signing app, which `cargo build` puts into the server. Only these targets need
# Node: without a build of it, a debug build has a page that says so, and a release
# build fails.
SIGNING_UI := apps/signing-ui
SIGNING_UI_NPM := $(SIGNING_UI)/node_modules/.package-lock.json
SIGNING_UI_PAGE := $(SIGNING_UI)/dist/index.html
SIGNING_UI_SAMPLE := $(SIGNING_UI)/dist-sample/index.html
# The folders are in the list too: their time changes when a file in them is deleted.
SIGNING_UI_SOURCES := $(shell find $(SIGNING_UI)/src ! -name '*.test.ts') apps/page-layout/index.ts \
	$(addprefix $(SIGNING_UI)/,index.html package.json tsconfig.json vite.config.ts)

$(SIGNING_UI_NPM): $(SIGNING_UI)/package-lock.json $(SIGNING_UI)/package.json
	cd $(SIGNING_UI) && npm ci --ignore-scripts --no-audit --no-fund
	touch $@

$(SIGNING_UI_PAGE): $(SIGNING_UI_NPM) $(SIGNING_UI_SOURCES)
	cd $(SIGNING_UI) && npm run build

$(SIGNING_UI_SAMPLE): $(SIGNING_UI_NPM) $(SIGNING_UI_SOURCES) \
		$(shell find $(SIGNING_UI)/e2e/sample ! -name '*.test.ts')
	cd $(SIGNING_UI) && npm run build:sample

$(SIGNING_UI)/page-modules.json: $(SIGNING_UI_PAGE)
	test -f $@ || (cd $(SIGNING_UI) && npm run build)
	touch $@

signing-ui: $(SIGNING_UI)/page-modules.json

signing-ui-lint: $(SIGNING_UI_NPM)
	cd $(SIGNING_UI) && npm run check

signing-ui-test: $(SIGNING_UI_NPM)
	cd $(SIGNING_UI) && npm run test

# The app's budget: the size of its build.
signing-ui-size: $(SIGNING_UI_PAGE)
	cd $(SIGNING_UI) && npm run budget

# Build after the page so the real server embeds the files we just checked.
signing-ui-e2e: signing-ui-size
	cargo build --locked -p signxline
	cd $(SIGNING_UI) && SIGNXLINE_BIN="$(abspath $(or $(CARGO_TARGET_DIR),target))/debug/signxline" npm run e2e -- $(if $(BROWSER),--project="$(BROWSER)-*") $(if $(SHARD),--shard=$(SHARD))

# How long a slow phone needs until a page with an image and 50 fields can be used. Only
# for whoever wants to know: the times depend on the CPU, the RAM and the load of this
# machine, so they are printed and never fail, and no other target runs this. Needs
# Chromium: run `npx playwright-core install chromium` in the app's folder, or name one
# in SIGNING_UI_CHROMIUM.
signing-ui-speed: $(SIGNING_UI_SAMPLE)
	cd $(SIGNING_UI) && npm run speed

# The same check as for the desktop app. It has no packages of its own.
signing-ui-deny:
	node $(DESKTOP)/release/npm-licences.mjs $(SIGNING_UI)/package-lock.json

.PHONY: test-completion-limits
test-completion-limits:
	cargo test --release --offline --locked -p signxline --test render_pool completion_at_every_limit -- --ignored --exact --nocapture

.PHONY: console
apps/console/node_modules/.package-lock.json: apps/console/package.json apps/console/package-lock.json
	cd apps/console && npm ci --ignore-scripts --no-audit --no-fund

console: apps/console/node_modules/.package-lock.json
	cd apps/console && npm run build && node scripts/licenses.mjs
