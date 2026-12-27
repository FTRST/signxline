<script setup lang="ts">
import { allowed } from "./rights";
import { onMounted, onUnmounted, ref } from "vue";
import { accept, clearSession, logout, LostSession, session, switchAccount, type Session } from "./api";
import { dirty, flushAll, keep } from "./queue";
import { leaveGuard, visible } from "./switch";
import { leave, longest, visiting } from "./visit";
import SessionBar from "./Session.vue";

import List from "./List.vue";
import { en } from "./strings";

const identity = ref<Session>();
const failed = ref(false);
const unavailable = ref(false);

const visit = visiting();
const over = ref(false);
// A visit doesn't depend on the login.
const channel = !visit && typeof BroadcastChannel === "function" ? new BroadcastChannel("console") : undefined;
let switching: Promise<Session> | undefined;
let generation = 0;
let expiry: number | undefined;
let scope: string | undefined;
const signedOut = ref(false);
const signingOut = ref(false);
const logoutFailed = ref(false);

function clearView() {
  generation++;
  clearTimeout(expiry);
  identity.value = undefined;
}

function clear() {
  clearView();
  if (!signingOut.value && !logoutFailed.value) clearSession();
}

function lost() {
  keep();
  clear();
  if (visit) void leave().then(gone => { over.value = !gone; });
  else failed.value = true;
}

function check() {
  return load();
}

async function load(accountId?: string) {
  clearView();
  if (accountId) keep();
  if (signingOut.value || logoutFailed.value) return;
  if (document.hidden) flushAll();
  if (document.hidden || signedOut.value) return clearSession();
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
    accept(user);
    keep(user.scope, visit ? longest : remaining);
    scope = user.scope;
    // Changes have kept a visit open for longer than it said.
    expiry = window.setTimeout(visit ? check : lost, remaining);
    identity.value = user;
  } catch (error) {
    if (request !== generation) return;
    // Without an answer the session may still be good. Unsaved edits wait for the retry.
    if (error instanceof LostSession || accountId || switching || !dirty()) {
      switching = undefined;
      lost();
    } else {
      clear();
      unavailable.value = true;
    }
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
  <SessionBar v-if="identity" :identity="identity" :dirty="dirty()" @switch="load" @logout="signOut">
    <strong><bdi>{{ visible(identity.name ?? "") }}</bdi></strong>
    <bdi>{{ identity.account }}</bdi>
  </SessionBar>
  <main id="main" tabindex="-1">
    <h1>{{ en.title }}</h1>
    <div role="status">
      <p v-if="logoutFailed">{{ en.logoutFailed }} <button @click="signOut">{{ en.retry }}</button></p>
      <p v-else-if="unavailable">{{ en.unavailable }} <button @click="check">{{ en.retryLoad }}</button></p>
      <p v-else-if="over">{{ en.over }}</p>
      <p v-else-if="failed || signedOut">{{ signedOut ? en.signedOut : en.failed }} <a href="/console/login">{{ en.login }}</a></p>
      <p v-else-if="identity && !identity.account">{{ en.noAccount }}</p>
      <p v-else-if="!identity">{{ signingOut ? en.signingOut : en.loading }}</p>
    </div>
    <List v-if="identity?.account && allowed(identity.rights, 'list')" :can-create="allowed(identity.rights, 'create')" :key="identity.scope" @lost="lost" />
  </main>
</template>

<style>
body { margin: auto; max-width: 54rem; padding: 1rem; font: 1rem/1.5 system-ui; color: #182838; overflow-wrap: anywhere; }
a { display: inline-block; padding-block: .75rem; color: #005198; }
:focus-visible { outline: 3px solid #005198; outline-offset: 3px; }
button, select, input { font: inherit; max-width: 100%; min-height: 44px; box-sizing: border-box; }
header, dl { display: grid; gap: .5rem; }
ul { padding: 0; list-style: none; }
li { border-top: 1px solid #687788; }
h2 { font-size: 1.2rem; }
dl { grid-template-columns: auto 1fr; }
dt { font-weight: bold; }
dd { margin: 0; }
</style>
