.PHONY: dev test test-pg test-s3 test-convert test-corpus fuzz lint deny api api-spec api-check desktop-lint desktop-test desktop-deny \
	desktop-dev desktop-page desktop-notices desktop-package desktop-start-test \
	desktop-update-test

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

# The API contract (api/README.md). Fetches DocuSign's MIT-licensed spec at the
# pinned commit into api/.cache/, checks its SHA-256 against api/README.md,
# then writes api/esignature.yaml (`api`) or compares it (`api-check`).
# Needs the network; not part of `make test` or CI.
API_SPEC_COMMIT := 858a3ae59b0edbc8beea4fa3a6d7fe803833dd68
API_SPEC_FILE := esignature.rest.swagger-v2.1.json
API_SPEC := api/.cache/$(API_SPEC_FILE)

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
		--operations api/operations.yaml --out api/esignature.yaml

api-check: api-spec
	cargo run -q -p signxline-apitool -- check --spec $(API_SPEC) \
		--operations api/operations.yaml --contract api/esignature.yaml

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

# Start the built app and check that its page works.
desktop-start-test:
	cd $(DESKTOP) && $(DESKTOP_SCREEN) node release/start-test.mjs "$(DESKTOP_EXECUTABLE)"

# Build the app twice, install the first one, and let it update itself. On Linux it only
# has to find the new version. On Windows this installs signxline for the current user
# and removes it again, so it refuses to run if there is one.
desktop-update-test: desktop-notices
	cd $(DESKTOP) && $(DESKTOP_SCREEN) node release/update-test.mjs
