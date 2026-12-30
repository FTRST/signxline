FROM docker.io/library/composer:2@sha256:87eb088fe4f5fdd68c9774105352631ec6f822400ef2569dbc47fd8c52441416 AS composer
FROM docker.io/library/php:8.4-cli@sha256:d651ca5519da2540f5c7c90488f6e6296a8a768abe6d379a6f53b73d5c413b89
COPY --from=composer /usr/bin/composer /usr/local/bin/composer
WORKDIR /sdk
COPY composer.json composer.lock ./
RUN apt-get update && apt-get install -y --no-install-recommends unzip \
    && composer install --no-dev --no-interaction --no-plugins --no-scripts
ARG SDK_VERSION
RUN php -r 'require "vendor/autoload.php"; exit(ltrim(Composer\InstalledVersions::getPrettyVersion("docusign/esign-client"), "v") === getenv("SDK_VERSION") ? 0 : 1);'
COPY smoke.php /usr/local/bin/smoke
RUN chmod +x /usr/local/bin/smoke \
    && printf 'curl.cainfo=/trust/ca.crt\ndisplay_errors=stderr\n' > "$PHP_INI_DIR/conf.d/smoke.ini" \
    && php -l /usr/local/bin/smoke
