<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { browse, clearSession, logout, session, type Session, type Summary } from "./api";
import SessionBar from "./Session.vue";

const en = {
  title: "Envelopes", skip: "Skip to envelopes", loading: "Loading…",
  empty: "No envelopes yet.", noAccount: "You have no account memberships.",
  signedOut: "Signed out.", failed: "Unable to load your envelopes.", login: "Sign in",
  owner: "Owner", status: "Status", untitled: "Untitled envelope",
};
const identity = ref<Session>();
const rows = ref<Summary[]>();
const failed = ref(false);

function visible(text: string) {
  return text.replace(/[\p{Cc}\p{Cf}]/gu, c =>
    "U+" + c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0"));
}

let generation = 0;
let expiry: number | undefined;
let scope: string | undefined;
const signedOut = ref(false);
let signingOut = false;

function clear() {
  generation++;
  clearTimeout(expiry);
  clearSession();
  identity.value = undefined;
  rows.value = undefined;
}

function lost() {
  clear();
  failed.value = true;
}

async function check() {
  clear();
  if (document.hidden || signingOut || signedOut.value) return;
  failed.value = false;
  const request = generation;
  try {
    const user = await session();
    if (request !== generation) return;
    const remaining = Date.parse(user.expiresAt) - Date.now();
    if (!(remaining > 0) || (scope && user.scope !== scope)) return lost();
    scope = user.scope;
    expiry = window.setTimeout(lost, remaining);
    identity.value = user;
    if (user.account) {
      const listing = await browse();
      if (request === generation) rows.value = listing.rows;
    }
  } catch {
    if (request === generation) lost();
  }
}

async function signOut() {
  const done = logout();
  clear();
  signingOut = true;
  try {
    await done;
    signedOut.value = true;
  } catch {
    lost();
  } finally {
    signingOut = false;
  }
}

function restore(event: PageTransitionEvent) {
  if (event.persisted) void check();
}

onMounted(() => {
  document.addEventListener("visibilitychange", check);
  window.addEventListener("pagehide", clear);
  window.addEventListener("pageshow", restore);
  void check();
});
onUnmounted(() => {
  document.removeEventListener("visibilitychange", check);
  window.removeEventListener("pagehide", clear);
  window.removeEventListener("pageshow", restore);
  clear();
});
</script>

<template>
  <a href="#main">{{ en.skip }}</a>
  <SessionBar v-if="identity" :identity="identity" @logout="signOut">
    <strong><bdi>{{ visible(identity.name ?? "") }}</bdi></strong>
    <bdi>{{ identity.account }}</bdi>
  </SessionBar>
  <main id="main" tabindex="-1">
    <h1>{{ en.title }}</h1>
    <div role="status">
      <p v-if="failed || signedOut">{{ signedOut ? en.signedOut : en.failed }} <a href="/console/login">{{ en.login }}</a></p>
      <p v-else-if="identity && !identity.account">{{ en.noAccount }}</p>
      <p v-else-if="!rows">{{ en.loading }}</p>
      <p v-else-if="!rows.length">{{ en.empty }}</p>
    </div>
    <ul v-if="rows?.length">
      <li v-for="row in rows" :key="row.id">
        <h2><bdi>{{ visible(row.subject) || en.untitled }}</bdi></h2>
        <dl>
          <dt>{{ en.owner }}</dt><dd><bdi>{{ visible(row.owner) }}</bdi></dd>
          <dt>{{ en.status }}</dt><dd><bdi>{{ visible(row.status) }}</bdi></dd>
        </dl>
      </li>
    </ul>
  </main>
</template>

<style>
body { margin: auto; max-width: 54rem; padding: 1rem; font: 1rem/1.5 system-ui; color: #182838; overflow-wrap: anywhere; }
a { display: inline-block; padding-block: .75rem; color: #005198; }
:focus-visible { outline: 3px solid #005198; outline-offset: 3px; }
header, dl { display: grid; gap: .5rem; }
ul { padding: 0; list-style: none; }
li { border-top: 1px solid #687788; }
h2 { font-size: 1.2rem; }
dl { grid-template-columns: auto 1fr; }
dt { font-weight: bold; }
dd { margin: 0; }
</style>
