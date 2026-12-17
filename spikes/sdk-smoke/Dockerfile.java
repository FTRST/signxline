# signxline SDK smoke kit, Java runner image. Resolves the SDK
# (com.docusign:docusign-esign-java 6.4.0, MIT) and its dependencies, and
# compiles our own client (java/Smoke.java), at build time; at run time it
# needs no network. Build context: spikes/sdk-smoke.
FROM docker.io/library/maven:3-eclipse-temurin-17
RUN command -v curl >/dev/null || (apt-get update -qq && apt-get install -y -qq curl >/dev/null)
COPY java/pom.xml /build/pom.xml
COPY java/Smoke.java /build/src/main/java/Smoke.java
RUN cd /build \
 && mvn -B -q compile dependency:copy-dependencies -DincludeScope=runtime -DoutputDirectory=/app/lib \
 && cp -r target/classes /app/classes \
 && mkdir -p /deps \
 && ls /app/lib | sed -n 's/^docusign-esign-java-\(.*\)\.jar$/docusign-esign-java \1/p' > /deps/SDK_VERSION \
 && rm -rf /build
