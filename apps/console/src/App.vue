<script setup lang="ts">
import { onMounted, ref } from "vue";
import { browse, session, type Session, type Summary } from "./api";

const en = {
  title: "Envelopes", skip: "Skip to envelopes", loading: "Loading…",
  empty: "No envelopes yet.", noAccount: "You have no account memberships.",
  failed: "Unable to load your envelopes.", login: "Sign in",
  owner: "Owner", status: "Status", untitled: "Untitled envelope",
};
const identity = ref<Session>();
const rows = ref<Summary[]>();
const failed = ref(false);

function visible(text: string) {
  return text.replace(/[\p{Cc}\p{Cf}]/gu, c =>
    "U+" + c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0"));
}

onMounted(async () => {
  try {
    identity.value = await session();
    if (identity.value.account) rows.value = (await browse()).rows;
  } catch {
    identity.value = undefined;
    failed.value = true;
  }
});
</script>

<template>
  <a href="#main">{{ en.skip }}</a>
  <header v-if="identity?.account">
    <strong><bdi>{{ visible(identity.name ?? "") }}</bdi></strong>
    <bdi>{{ identity.account }}</bdi>
  </header>
  <main id="main" tabindex="-1">
    <h1>{{ en.title }}</h1>
    <div role="status">
      <p v-if="failed">{{ en.failed }} <a href="/console/login">{{ en.login }}</a></p>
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
