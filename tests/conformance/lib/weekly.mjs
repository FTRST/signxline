// Only in a disposable weekly checkout. Change the runner recipes and pins,
// never the examples. A dependency conflict is a weekly failure.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { parsePins } from "./pins.mjs";
import { verdicts } from "./results.mjs";

// Only the checked result travels to the weekly issue.
export function weeklyCells(report) {
  return verdicts(report, report.pins).map(({ scenario, language, result }) => ({ scenario, language, result }));
}

async function latest(language) {
  const get = async url => {
    const response = await fetch(url);
    assert.ok(response.ok, url);
    return response;
  };
  switch (language) {
    case "node":
      return (await (await get("https://registry.npmjs.org/docusign-esign/latest")).json()).version;
    case "python":
      return (await (await get("https://pypi.org/pypi/docusign-esign/json")).json()).info.version;
    case "java": {
      const xml = await (await get("https://repo.maven.apache.org/maven2/com/docusign/docusign-esign-java/maven-metadata.xml")).text();
      return xml.match(/<release>([^<]+)<\/release>/)[1];
    }
    case "csharp": {
      const index = await (await get("https://api.nuget.org/v3-flatcontainer/docusign.esign.dll/index.json")).json();
      return index.versions.filter(v => !v.includes("-")).at(-1);
    }
  }
}

function replace(file, before, after) {
  const text = readFileSync(file, "utf8");
  assert.equal(text.split(before).length, 2, file);
  writeFileSync(file, text.replace(before, after));
}

// The examples name an older SDK than the newest, and Spring Boot an older
// Jersey than either. All its parts take the newest SDK's version. The Rooms SDK
// has old copies of Jersey's classes in its own jar, so it comes last (#119).
async function jerseyOf(version) {
  const url = `https://repo.maven.apache.org/maven2/com/docusign/docusign-esign-java/${version}/docusign-esign-java-${version}.pom`;
  const response = await fetch(url);
  assert.ok(response.ok, url);
  return (await response.text()).match(/<jersey-version>([^<]+)<\/jersey-version>/)[1];
}

export function update(language, commit, version, jersey) {
  assert.match(commit, /^[a-f0-9]{40}$/);
  assert.match(version, /^\d+(?:\.\d+){1,3}$/);
  const source = parsePins(readFileSync("pins.toml", "utf8")).sources[language];
  const [sdk, old] = source.sdk.split(" ");
  replace("pins.toml", source.commit, commit);
  replace("pins.toml", source.sdk, sdk + " " + version);
  const file = language + "/Dockerfile";
  switch (language) {
    case "node":
      replace(file, "npm ci", `npm install --save-exact docusign-esign@${version}`);
      break;
    case "python":
      replace(file, "pip install --no-index -r requirements.txt",
        `grep -iv '^docusign-esign' requirements.txt > weekly.txt && pip install -r weekly.txt docusign-esign==${version}`);
      break;
    case "java":
      assert.match(jersey, /^\d+(?:\.\d+){1,3}$/);
      replace(file, "RUN mvn dependency:build-classpath",
        `RUN sed -i '/<artifactId>docusign-esign-java<\\/artifactId>/,/<\\/dependency>/s|<version>[^<]*</version>|<version>${version}</version>|' pom.xml \\\n` +
        `    && sed -i 's|<jersey2.version>[^<]*</jersey2.version>|<jersey2.version>${jersey}</jersey2.version><jersey.version>${jersey}</jersey.version>|' pom.xml \\\n` +
        `    && grep -F '<jersey.version>${jersey}<' pom.xml \\\n` +
        "    && export MAVEN_ARGS='--batch-mode --no-transfer-progress -Dmaven.repo.local=/deps/repository' && mvn dependency:build-classpath");
      replace(file, "-Dmdep.outputFile=/deps/classpath", `-Dmdep.outputFile=/deps/classpath && grep -F '/docusign-esign-java-${version}.jar' /deps/classpath && sed -E -i 's#^(.*:)?([^:]*/docusign-rooms-java[^:]*):(.*)$#\\1\\3:\\2#' /deps/classpath`);
      break;
    case "csharp":
      replace("csharp/Driver/Driver.csproj", `Version="[${old}]"`, `Version="[${version}]"`);
      writeFileSync(file, `\nRUN curl -fsS --retry 3 https://api.nuget.org/v3-flatcontainer/docusign.esign.dll/${version}/docusign.esign.dll.${version}.nupkg -o docusign.esign.dll.${version}.nupkg\n`, { flag: "a" });
  }
}

if (import.meta.main) {
  assert.equal(process.env.GITHUB_EVENT_NAME, "schedule");
  const language = process.argv[2];
  const { repository } = parsePins(readFileSync("pins.toml", "utf8")).sources[language];
  const head = execFileSync("git", ["ls-remote", repository, "HEAD"], { encoding: "utf8" });
  const version = await latest(language);
  update(language, head.split("\t")[0], version, language === "java" ? await jerseyOf(version) : undefined);
}
