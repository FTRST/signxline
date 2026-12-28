<script setup lang="ts">
import { allowed } from "./rights";
import { onMounted, onUnmounted, ref } from "vue";
import { accept, clearSession, finish, logout, LostSession, probe, session, step, switchAccount, type Session } from "./api";
import { dirty, flushAll, keep } from "./queue";
import { localInstant, zone } from "./display";
import { leaveGuard, mayLeave, visible } from "./switch";
import { base, done, ended, first, leave, longest, openVisit, shown, visiting, waiting } from "./visit";
import Banner from "./Banner.vue";
import Progress from "./Progress.vue";
import SessionBar from "./Session.vue";

import List from "./List.vue";
import { en } from "./strings";

const identity = ref<Session>();
const failed = ref(false);
const unavailable = ref(false);

const visit = visiting();
const over = ref<keyof typeof en.ends>();
const ending = ref<string>();
const exitFailed = ref(false);
const busy = ref(false);
// Nothing can be typed that would be lost on the way out.
const moving = ref(false);
const unsaved = ref(false);
// A visit doesn't depend on the login.
const channel = typeof BroadcastChannel === "function" ? new BroadcastChannel(visit ? base() : "console") : undefined;
let switching: Promise<Session> | undefined;
let generation = 0;
let expiry: number | undefined;
let until = 0;
let scope: string | undefined;
const signedOut = ref(false);
const signingOut = ref(false);
const logoutFailed = ref(false);

function clearView() {
  generation++;
  clearTimeout(expiry);
  ending.value = undefined;
  identity.value = undefined;
}

function clear() {
  clearView();
  if (!signingOut.value && !logoutFailed.value) clearSession();
}

function lost() {
  if (visit && identity.value && !done()) return void recover(identity.value.step);
  end();
}

function end() {
  // Whoever left by themselves was asked. This was another tab, or time.
  if (visit && !done() && dirty()) unsaved.value = true;
  keep();
  // Its other tabs lead back too.
  if (visit && done()) channel?.postMessage(null);
  clear();
  if (visit) void leave(unsaved.value).then(how => {
    if (how === "offline") unavailable.value = true;
    else if (how !== "left") over.value = how;
  });
  else failed.value = true;
}

/** Another tab may have taken the visit to its other step, where less is allowed. */
async function recover(before: Session["step"]) {
  const request = generation;
  try {
    const now = await probe();
    if (request !== generation) return;
    // The page can't go on with what it is still allowed.
    if (now.step === before) ended(await finish("error"));
    if (request !== generation) return;
    if (done()) return end();
    keep();
    adopt(now);
  } catch (error) {
    if (request !== generation) return;
    if (error instanceof LostSession) end();
    else offline();
  }
}

/** Without an answer nobody knows whether it is over. */
function offline() {
  clear();
  unavailable.value = true;
}

const notice = 5 * 60 * 1000;
function adopt(user: Session) {
  accept(user);
  const remaining = Date.parse(user.expiresAt) - Date.now();
  keep(user.scope, visit ? longest : remaining);
  scope = user.scope;
  until = Date.parse(user.expiresAt);
  if (visit) openVisit(user);
  identity.value = user;
  clearTimeout(expiry);
  ending.value = undefined;
  if (!visit) expiry = window.setTimeout(lost, remaining);
  else if (remaining > notice) expiry = window.setTimeout(look, remaining - notice);
  else {
    ending.value = user.expiresAt;
    expiry = window.setTimeout(look, remaining);
  }
}

/** Changes have kept a visit open for longer than it said. */
async function look() {
  const request = generation;
  try {
    const user = await probe();
    if (request !== generation) return;
    if (Date.parse(user.expiresAt) > Date.now()) adopt(user);
    else end();
  } catch (error) {
    if (request !== generation) return;
    if (error instanceof LostSession) end();
    else if (until <= Date.now()) offline();
    else expiry = window.setTimeout(look, Math.min(30_000, until - Date.now()));
  }
}

/** Nothing is left unsaved without asking. */
async function settled(save = true) {
  if (save) await flushAll();
  return mayLeave(dirty(), dirty() && window.confirm(en.abandon));
}

async function go(how: "forward" | "back" | "activity" | "save" | "cancel") {
  if (busy.value) return;
  busy.value = true;
  moving.value = how !== "activity";
  exitFailed.value = false;
  const request = generation;
  try {
    if (how !== "activity" && !await settled(how !== "cancel")) return;
    if (request !== generation) return;
    if (how === "save" || how === "cancel") {
      ended(await finish(how));
      if (request === generation) end();
    } else {
      const user = await step(how);
      if (request !== generation) return;
      if (how !== "activity") keep();
      adopt(user);
    }
  } catch (error) {
    if (request !== generation) return;
    if (error instanceof LostSession) lost();
    else exitFailed.value = true;
  } finally {
    busy.value = moving.value = false;
  }
}

/** The visitor has left the envelope that the visit began with. */
const returns = () => shown.value?.start === "draft" && shown.value.canReturn;
function left() {
  if (returns()) void go("save");
  else first.value = undefined;
}

function check() {
  return load();
}

async function load(accountId?: string) {
  clearView();
  if (accountId) keep();
  if (signingOut.value || logoutFailed.value) return;
  if (document.hidden) void flushAll();
  if (document.hidden || signedOut.value || over.value) return clearSession();
  failed.value = unavailable.value = false;
  const request = generation;
  try {
    if (accountId) {
      switching = switchAccount({ accountId }).then(user => {
        channel?.postMessage(null);
        return user;
      });
    }
    const expected = switching && await switching;
    if (request !== generation) return;
    const user = accountId && expected ? expected : await session();
    if (request !== generation) return;
    if (expected && (user.account !== expected.account || user.scope !== expected.scope)) {
      switching = undefined;
      return lost();
    }
    const remaining = Date.parse(user.expiresAt) - Date.now();
    if (!(remaining > 0) || (!expected && scope && user.scope !== scope)) return lost();
    switching = undefined;
    adopt(user);
  } catch (error) {
    if (request !== generation) return;
    // Without an answer the session may still be good. Unsaved edits wait for the retry.
    if (error instanceof LostSession || accountId || switching || !(visit || dirty())) {
      switching = undefined;
      lost();
    } else offline();
  }
}

async function signOut() {
  signingOut.value = true;
  logoutFailed.value = false;
  clearView();
  try {
    await logout();
    keep();
    channel?.postMessage(null);
    clearSession();
    signedOut.value = true;
  } catch {
    logoutFailed.value = true;
  } finally {
    signingOut.value = false;
  }
}

function restore(event: PageTransitionEvent) {
  if (event.persisted) void check();
}

const guard = leaveGuard(dirty);
onMounted(() => {
  window.addEventListener("beforeunload", guard);
  if (channel) channel.onmessage = () => {
    if (visit) return void (identity.value && look());
    scope = undefined;
    void check();
  };
  document.addEventListener("visibilitychange", check);
  window.addEventListener("pagehide", clear);
  window.addEventListener("pageshow", restore);
  void check();
});
onUnmounted(() => {
  window.removeEventListener("beforeunload", guard);
  keep();
  channel?.close();
  document.removeEventListener("visibilitychange", check);
  window.removeEventListener("pagehide", clear);
  window.removeEventListener("pageshow", restore);
  clearSession();
  clearView();
});
</script>

<template>
  <a href="#main">{{ en.skip }}</a>
  <header v-if="identity && shown" class="visit"><Banner :visit="shown" /></header>
  <SessionBar v-else-if="identity" :identity="identity" :dirty="dirty()" @switch="load" @logout="signOut">
    <strong><bdi>{{ visible(identity.name ?? "") }}</bdi></strong>
    <bdi>{{ identity.account }}</bdi>
  </SessionBar>
  <main id="main" tabindex="-1">
    <h1>{{ en.title }}</h1>
    <div role="status">
      <p v-if="logoutFailed">{{ en.logoutFailed }} <button @click="signOut">{{ en.retry }}</button></p>
      <p v-else-if="unavailable">{{ en.unavailable }} <button @click="check">{{ en.retryLoad }}</button></p>
      <p v-else-if="over"><template v-if="unsaved">{{ en.unsaved }} </template><a v-if="waiting" :href="waiting">{{ en.exits.return }}</a><template v-else>{{ en.ends[over] }}</template></p>
      <p v-else-if="failed || signedOut">{{ signedOut ? en.signedOut : en.failed }} <a href="/console/login">{{ en.login }}</a></p>
      <p v-else-if="identity && !identity.account">{{ en.noAccount }}</p>
      <p v-else-if="!identity">{{ signingOut ? en.signingOut : en.loading }}</p>
    </div>
    <div v-if="identity && shown" class="exits">
      <p v-if="ending" role="alert">{{ en.ending(localInstant(ending, zone)) }} <button :disabled="busy" @click="go('activity')">{{ en.stay }}</button></p>
      <p v-if="exitFailed" role="alert">{{ en.exitFailed }}</p>
      <button v-if="shown.steps.includes('back')" :disabled="busy" @click="go('back')">{{ en.exits.back }}</button>
      <button v-if="shown.steps.includes('forward')" :disabled="busy" @click="go('forward')">{{ en.exits.continue }}</button>
      <template v-if="shown.canReturn">
        <button v-if="shown.kind === 'console'" :disabled="busy" @click="go('save')">{{ en.exits.return }}</button>
        <template v-else>
          <button v-if="shown.exits.includes('save')" :disabled="busy" @click="go('save')">{{ shown.continues && !shown.steps.includes('forward') ? en.exits.continue : en.exits.save }}</button>
          <button v-if="shown.exits.includes('cancel')" :disabled="busy" @click="go('cancel')">{{ en.exits.cancel }}</button>
        </template>
      </template>
    </div>
    <div :inert="moving">
    <List v-if="identity?.account && allowed(identity.rights, 'list')" :can-create="allowed(identity.rights, 'create')" :key="identity.scope"
      :start="first" :returns="returns()" @left="left" @lost="lost" />
    <Progress v-else-if="identity && shown?.targetId" :id="shown.targetId" :key="identity.step" @lost="lost" />
    </div>
  </main>
</template>

<style>
body { margin: auto; max-width: 54rem; padding: 1rem; font: 1rem/1.5 system-ui; color: #182838; overflow-wrap: anywhere; }
a { display: inline-block; padding-block: .75rem; color: #005198; }
:focus-visible { outline: 3px solid #005198; outline-offset: 3px; }
button, select, input { font: inherit; max-width: 100%; min-height: 44px; box-sizing: border-box; }
header, dl { display: grid; gap: .5rem; }
html:has(header.visit) { scroll-padding-top: 9rem; }
@media (min-height: 30rem) { header.visit { position: sticky; top: 0; z-index: 1; } }
.exits { display: flex; flex-wrap: wrap; gap: .75rem; }
.exits p { flex-basis: 100%; }
ul { padding: 0; list-style: none; }
li { border-top: 1px solid #687788; }
h2 { font-size: 1.2rem; }
dl { grid-template-columns: auto 1fr; }
dt { font-weight: bold; }
dd { margin: 0; }
</style>
