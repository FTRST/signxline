FROM docker.io/library/ruby:3.4-slim@sha256:15ad629604021572bc957c16e5d72317957096d99c17de0bd9a4e92677731688
WORKDIR /sdk
COPY Gemfile Gemfile.lock ./
ENV BUNDLE_GEMFILE=/sdk/Gemfile
# json has a C extension. ffi comes ready built for this platform.
RUN apt-get update && apt-get install -y --no-install-recommends libcurl4t64 gcc make libc6-dev \
    && BUNDLE_FROZEN=true bundle _2.6.9_ install
ARG SDK_VERSION
RUN bundle exec ruby -rdocusign_esign -e 'abort unless DocuSign_eSign::VERSION == ENV.fetch("SDK_VERSION"); abort if Gem.loaded_specs.fetch("ffi").platform.to_s == "ruby"'
COPY smoke.rb /usr/local/bin/smoke
RUN chmod +x /usr/local/bin/smoke && ruby -c /usr/local/bin/smoke
