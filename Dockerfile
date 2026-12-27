# The signxline server for linux/amd64 and linux/arm64 (D-0185):
#
#   docker build -t signxline .
#
# The programs are compiled on the platform of the machine that builds, for
# the platform of the image, so nothing has to be emulated: the last stage
# only copies files. Podman builds it too, with BUILDAH_FORMAT=docker, since
# its own image format has no health check.
#
# An image that is given to others must have the licence texts of the packages
# in the program: run `node scripts/notices.mjs licences` and build with
# `--build-arg LICENCES=required`, which fails if one is missing, as
# .github/workflows/release.yml does it.

# --- The signing app
FROM --platform=$BUILDPLATFORM docker.io/library/node:26-slim@sha256:0266f6c9d930c7e62881a56f737231ea23fc02b0e96703da0784a09032f71389 AS page
WORKDIR /page
COPY apps/signing-ui/package.json apps/signing-ui/package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY apps/signing-ui/index.html apps/signing-ui/tsconfig.json apps/signing-ui/vite.config.ts ./
COPY apps/signing-ui/src ./src
# Both pages import it as a neighbour of their own folder.
COPY apps/page-layout /page-layout
RUN npm run build

FROM page AS console
WORKDIR /console
COPY apps/console/package.json apps/console/package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY apps/console/ ./
RUN npm run build

# --- The server
FROM --platform=$BUILDPLATFORM docker.io/library/rust:1.98.0-slim-trixie@sha256:17d1ba895198f9934c6314ec5346a0d5115372f3243390c3d731e242f35c2f27 AS server
ARG TARGETARCH
ARG CARGO_BUILD_JOBS=4
ARG LICENCES=
# The version of this image, which is the one in rust-toolchain.toml.
ENV RUSTUP_TOOLCHAIN=1.98.0
WORKDIR /src
RUN set -eu; \
	case "$TARGETARCH" in \
		amd64) target=x86_64-unknown-linux-gnu; gcc=x86_64-linux-gnu-gcc; package=gcc-x86-64-linux-gnu ;; \
		arm64) target=aarch64-unknown-linux-gnu; gcc=aarch64-linux-gnu-gcc; package=gcc-aarch64-linux-gnu ;; \
		*) echo "no signxline image for $TARGETARCH" >&2; exit 1 ;; \
	esac; \
	packages=ca-certificates; \
	command -v "$gcc" || packages="$packages $package libc6-dev-$TARGETARCH-cross"; \
	apt-get update; \
	apt-get install -y --no-install-recommends $packages; \
	rm -rf /var/lib/apt/lists/*; \
	rustup target add "$target"; \
	printf '[build]\ntarget = "%s"\n[target.%s]\nlinker = "%s"\n' "$target" "$target" "$gcc" \
		> /usr/local/cargo/config.toml; \
	echo "$target" > /target
COPY . .
COPY --from=page /page/dist apps/signing-ui/dist
COPY --from=console /console/dist apps/console/dist
# Only what cargo downloads is cached. A cached target folder would be shared by
# every checkout, as they all lie in /src here, and cargo goes by the files'
# times: an older checkout would silently get another one's program.
RUN --mount=type=cache,id=signxline-cargo,target=/usr/local/cargo/registry \
	set -eu; \
	for file in THIRD-PARTY.txt RUST-STANDARD-LIBRARY.html; do \
		[ -z "$LICENCES" ] || [ -s "licences/$file" ] || { echo "licences/$file is missing: run scripts/notices.mjs" >&2; exit 1; }; \
	done; \
	cargo build --release --locked -p signxline; \
	mkdir -p /image/usr/local/bin /image/usr/share/doc/signxline /image/etc/ssl/certs /image/etc/signxline /image/data; \
	cp "target/$(cat /target)/release/signxline" /image/usr/local/bin/; \
	rm -r target; \
	cp LICENSE NOTICE /image/usr/share/doc/signxline/; \
	if [ -d licences ]; then cp -r licences /image/usr/share/doc/signxline/; fi; \
	cp /etc/ssl/certs/ca-certificates.crt /image/etc/ssl/certs/; \
	mkdir /image/usr/share/doc/ca-certificates; \
	cp /usr/share/doc/ca-certificates/copyright /image/usr/share/doc/ca-certificates/; \
	chmod 0700 /image/data; \
	chown 10001:10001 /image/data
# Where the image keeps things. A file mounted over it replaces it, and
# SIGNXLINE_* variables win over both. There is no key, password, account or
# certificate in it: the server refuses to start until it is given them.
COPY <<EOF /image/etc/signxline/config.yaml
server:
  listen: 0.0.0.0:8443
store:
  url: sqlite:///data/signxline.db?mode=rwc
blobs:
  kind: disk
  path: /data/blobs
completion:
  font_dir: /usr/share/fonts/signxline
EOF

# --- Fonts for what the program's own can't write
FROM --platform=$BUILDPLATFORM docker.io/library/debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS fonts
RUN set -eu; \
	apt-get update; \
	apt-get install -y --no-install-recommends fonts-noto-core fonts-noto-cjk; \
	mkdir -p /image/usr/share/fonts/signxline /image/usr/share/doc; \
	cd /usr/share/fonts; \
	for script in Arabic Armenian Bengali Devanagari Ethiopic Georgian Gujarati Gurmukhi Kannada Khmer Lao \
		Malayalam Myanmar Sinhala Tamil Telugu Thai; do \
		cp "truetype/noto/NotoSans$script-Regular.ttf" "truetype/noto/NotoSans$script-Bold.ttf" /image/usr/share/fonts/signxline/; \
	done; \
	cp opentype/noto/NotoSansCJK-Regular.ttc opentype/noto/NotoSansCJK-Bold.ttc /image/usr/share/fonts/signxline/; \
	for package in fonts-noto-core fonts-noto-cjk; do \
		mkdir "/image/usr/share/doc/$package"; \
		cp "/usr/share/doc/$package/copyright" "/image/usr/share/doc/$package/"; \
	done

# --- The image
FROM docker.io/library/debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
LABEL org.opencontainers.image.title="signxline" \
	org.opencontainers.image.source="https://github.com/occupysaas/signxline" \
	org.opencontainers.image.licenses="Apache-2.0"
COPY --from=fonts /image/ /
COPY --from=server /image/ /
USER 10001:10001
WORKDIR /data
VOLUME /data
EXPOSE 8443
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s --retries=3 \
	CMD ["signxline", "--config", "/etc/signxline/config.yaml", "healthcheck"]
ENTRYPOINT ["signxline", "--config", "/etc/signxline/config.yaml"]
CMD ["serve"]
