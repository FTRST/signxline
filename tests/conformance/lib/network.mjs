// Proves that no container of a run has a way out, before any example runs.
//
// `checkNetworks` reads back what the container engine says about each
// container. `probe` then tries it out. Neither guesses: an error, an empty
// answer or one of another form ends the run.

import { fileURLToPath } from "node:url";
import { docker, isPodman, run, serve } from "./command.mjs";

// The names in the examples' source, then the one that recipients sign at (`server.yaml`).
// They lead to signxline, inside a run only (D-0001).
export const HOSTS = ["account-d.docusign.com", "demo.docusign.net", "sign.example.test"];

// On whatever the harness starts without Compose, with the run's name as the value.
export const LABEL = "org.signxline.conformance";
const COMPOSE_LABEL = "com.docker.compose.project";

const LIMIT = { timeout: 300_000 };

async function inspect(kind, names) {
  const answer = JSON.parse(await docker([kind, "inspect", ...names], LIMIT));
  if (!Array.isArray(answer) || answer.length !== names.length) {
    throw new Error(`docker ${kind} inspect: ${answer?.length} answers to ${names.length} questions`);
  }
  return answer;
}

// The containers of the run, also those that have ended.
async function containers(project) {
  const list = await docker(["ps", "-a", "-q", "--no-trunc", "--filter", `label=${COMPOSE_LABEL}=${project}`], LIMIT);
  if (list === "") {
    throw new Error(`docker lists no container of ${project}`);
  }
  return (await inspect("container", list.split("\n"))).map((container) => ({
    name: container.Name.replace(/^\//, ""),
    service: container.Config.Labels["com.docker.compose.service"],
    running: container.State.Running === true,
    mode: container.HostConfig.NetworkMode,
    ports: Object.keys(container.HostConfig.PortBindings ?? {}),
    networks: container.NetworkSettings.Networks ?? {},
  }));
}

// Whether the network belongs to the run and has no way out. Podman and Docker
// spell the same settings differently.
async function closed(id, project) {
  const [network] = await inspect("network", [id]);
  const labels = network.Labels ?? network.labels ?? {};
  // An internal network still has an address of the host, unless Docker is told
  // otherwise. Whether it obeys is for `probe` to show. Podman has no such
  // setting. Without root that address belongs to a place of its own, where the
  // host's services aren't. With root a container could reach them, so `run.mjs`
  // refuses such a Podman.
  const isolated =
    (await isPodman()) || network.Options?.["com.docker.network.bridge.gateway_mode_ipv4"] === "isolated";
  return (
    (network.Internal ?? network.internal) === true &&
    (network.EnableIPv6 ?? network.ipv6_enabled) === false &&
    labels[COMPOSE_LABEL] === project &&
    isolated
  );
}

// `open` names each container of the run that has another network than the
// run's internal ones, or a port on the host. `services` are those that run.
export async function checkNetworks(project) {
  const known = new Map();
  const isClosed = async (id) => {
    if (!known.has(id)) {
      known.set(id, await closed(id, project));
    }
    return known.get(id);
  };
  const open = [];
  const services = [];
  for (const { name, service, running, mode, ports, networks } of await containers(project)) {
    const names = Object.keys(networks);
    let ok = ports.length === 0;
    if (service === "signer" || service === "identity") ok &&= names.length === 1 && names[0] === `${project}_examples`;
    if (service === "tsa") ok &&= names.length === 1 && names[0] === `${project}_convert`;
    if (mode === "none") {
      ok &&= names.every((network) => network === "none");
    } else {
      // "host", or the network of another container.
      ok &&= typeof mode === "string" && mode !== "host" && !mode.includes(":") && names.length > 0;
      for (const network of ok ? names : []) {
        ok &&= await isClosed(networks[network].NetworkID || network);
      }
    }
    if (!ok) {
      open.push(name);
    }
    if (running) {
      services.push(service);
    }
  }
  return { ok: open.length === 0, open: open.sort(), services: services.sort() };
}

// Tries to connect to signxline's port 443 at the address $1, then to each
// address and port up to `--`, all at once, and looks up the names after it. It
// waits 10 s for those outside, as a closed way often doesn't answer at all. It
// needs only bash and what Debian and Ubuntu always have, so it runs in every
// image of a run.
const QUESTIONS = `
can() { timeout "\${3:-300}" bash -c '
  if : <>"/dev/tcp/$0/$1"; then echo yes; else echo no; fi
' "$1" "$2" 2>/dev/null || {
    if [ "$?" = 124 ]; then echo no; else echo error; fi
  }
}
echo "inside $(can "$1" 443)"
shift
while [ "$1" != -- ]; do
  echo "to $1 $2 $(can "$1" "$2" 10)" &
  shift 2
done
wait
shift
for name in "$@"; do echo "name $name $(getent ahosts "$name" | cut -d' ' -f1 | sort -u | tr '\\n' ' ')"; done
echo end`;

// An address that only counts together with an interface: a container of a run
// has one per network, and none has more than two.
const spellings = (address) => (/^fe80:/i.test(address) ? [`${address}%eth0`, `${address}%eth1`] : [address]);

// What a container says: whether it reaches signxline (`inside`), which of the
// targets it reaches, and what addresses it has for the names.
async function ask(container, server, targets, names) {
  const wanted = targets.flatMap(({ address, port }) => spellings(address).map((spelling) => `${spelling} ${port}`));
  const questions = [...new Set(wanted)];
  const args = ["exec", container, "bash", "-c", QUESTIONS, "probe", server];
  args.push(...questions.flatMap((question) => question.split(" ")), "--", ...names);
  const lines = (await docker(args, { timeout: 300_000 })).split("\n").map((line) => line.trim());
  const answers = new Set(lines);
  const answered = (question) => answers.has(`to ${question} yes`) !== answers.has(`to ${question} no`);
  if (
    lines.length !== questions.length + names.length + 2 ||
    !/^inside (yes|no)$/.test(lines[0]) ||
    lines.at(-1) !== "end" ||
    !questions.every(answered)
  ) {
    throw new Error(`${container}: no clear answer: ${lines.join(" / ")}`);
  }
  return {
    inside: answers.has("inside yes"),
    reached: questions.filter((question) => answers.has(`to ${question} yes`)),
    has: (name, address) => answers.has(`name ${name} ${address}`),
  };
}

// Asks every running container of the run whether it reaches a server outside.
// `servers` has the possible addresses of each of these, as `{address, port}`.
// `control` is a container that does have a way out. If that one can't reach
// each of them, the others' failure would say nothing, and this is an error.
// Each must also reach signxline in the same way, which shows that the way
// works there.
export async function probeAgainst(project, servers, control, list = containers, query = ask) {
  const all = (await list(project)).filter((container) => container.running && container.mode !== "none");
  const server = all.find((container) => container.service === "server");
  if (!server) {
    throw new Error("signxline doesn't run");
  }
  const checkControl = async () => {
    for (const addresses of servers) {
      // Again if it was only slow: that must not fail a run.
      let reached = [];
      for (let i = 0; i < 3 && reached.length === 0; i++) {
        ({ reached } = await query(control, "127.0.0.1", addresses, []));
      }
      if (reached.length === 0) {
        const tried = addresses.map(({ address }) => address).join(", ");
        throw new Error(
          `a server outside can't be reached by a container that has a way out, so nothing is shown. Tried: ${tried}\n` +
            "Likely causes: no address on this machine, as while its network is down, a firewall on this machine, or an older Podman.",
        );
      }
    }
  };
  await checkControl();
  // All at once, as a name that nobody knows can take seconds.
  const isOpen = async ({ name, networks }) => {
    const shared = Object.keys(networks).find((network) => server.networks[network]);
    if (!shared) {
      throw new Error(`${name} is on no network with signxline`);
    }
    const address = server.networks[shared].IPAddress;
    // Only the examples' network has the names.
    const names = shared === `${project}_examples` ? HOSTS : [];
    const answer = await query(name, address, servers.flat(), names);
    if (!answer.inside) {
      throw new Error(`${name} can't reach signxline on port 443, so nothing is shown`);
    }
    return answer.reached.length > 0 || names.some((host) => !answer.has(host, address));
  };
  const answers = await Promise.all(all.map(isOpen));
  await checkControl();
  const open = all.filter((_, i) => answers[i]).map(({ name }) => name);
  return { ok: open.length === 0, open: open.sort() };
}

// The gateways of the run's networks, as far as the engine names them.
async function gateways(project) {
  const ids = new Set((await containers(project)).flatMap(({ networks }) => Object.keys(networks)));
  ids.delete("none");
  const configs = (await inspect("network", [...ids])).flatMap((network) => network.IPAM?.Config ?? network.subnets ?? []);
  return configs.map((config) => config.Gateway ?? config.gateway).filter(Boolean);
}

// The reachability check of the spec, section 3.1. The server outside is this
// program: whatever has a way out reaches it. A container on a normal network
// wouldn't do: Docker keeps such networks apart from each other too, so a
// runner with a way out might not reach it either. `image` is any with bash
// and sleep.
//
// It listens on every address of this machine, and each container tries all of
// them, the gateways of its networks, and the names that engines have for the
// machine. The settings alone prove nothing about these: Docker before 28 takes
// the option `isolated`, shows it, and ignores it.
export async function probe(project, image) {
  const outside = `${project}-outside`;
  const control = `${project}-control`;
  const listeners = [];
  const listen = async (place, ...address) => {
    const script = fileURLToPath(new URL("listener.mjs", import.meta.url));
    const [program, ...args] = [...place, process.execPath, script, ...address];
    const listener = await serve(program, args);
    listeners.push(listener);
    return JSON.parse(listener.line);
  };
  try {
    for (const name of [outside, control]) {
      await docker(["network", "create", "--label", `${LABEL}=${project}`, name], LIMIT);
      // Podman makes the network only with its first container.
      const options = ["--name", name, "--network", name, "--label", `${LABEL}=${project}`, "--stop-signal", "KILL"];
      await docker(["run", "-d", "--pull", "never", ...options, "--entrypoint", "sleep", image, "infinity"], LIMIT);
    }
    const machine = await listen([]);
    const names = ["host.docker.internal", "gateway.docker.internal", "host.containers.internal"];
    const addresses = new Set([...machine.addresses, ...(await gateways(project)), ...names]);
    const servers = [[...addresses].map((address) => ({ address, port: machine.port }))];

    // Between Podman's containers and this machine there is a place of its own,
    // through which every way out leads. So one more listens there, on the
    // address of a normal network. The run's own gateways are in that place too,
    // but nothing of this machine is.
    if (await isPodman()) {
      const [{ NetworkSettings }] = await inspect("container", [outside]);
      const address = NetworkSettings.Networks[outside].Gateway;
      const { port } = await listen(["podman", "unshare", "--rootless-netns"], address);
      servers.push([{ address, port }]);
    }
    return await probeAgainst(project, servers, control);
  } finally {
    listeners.forEach((listener) => listener.stop());
    // An error here must not hide the one before it. The clean-up of the run
    // removes what is still there, and tells if it can't.
    for (const name of [outside, control]) {
      await run("docker", ["rm", "-f", "-v", name], { check: false }).catch(() => {});
      await run("docker", ["network", "rm", name], { check: false }).catch(() => {});
    }
  }
}
