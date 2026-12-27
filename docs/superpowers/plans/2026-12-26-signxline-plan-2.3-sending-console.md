# Plan 2.3 Sending Console Implementation Plan

**Goal** — Let a sender sign in, prepare, send, follow and retrieve an envelope by phone or keyboard.
Let applications open the same work with limited rights.

**Architecture** — Embed a second Vue app on the OAuth origin. Route browser and bearer requests
through separate guards into shared Rust operations. Decide rights and effects on locked rows.
Start with one private vertical slice. Widen it in design §10 order.

**Tech stack** — Rust, Axum, SQLx, SQLite, PostgreSQL, Vue 3, TypeScript, Vite, Vitest and Playwright.

**Spec** — [Sending console](../specs/2026-12-26-signxline-plan-2.3-sending-console-design.md), D-0230 through D-0239.

## Global Constraints

- One PR on `plan-2.3-sending-console`, Closes #13. Estimates include tests except generated output.
  Keep each increment runnable. Keep unfinished routes on an unmounted router for integration tests and hide unsupported controls.
  Use existing REST fixtures until the corresponding editor works. Use original text, icons and files.
  Only use permitted public contracts and licensed examples. Never observe a live service.
- A, O, S, B and K denote `crates/signxline-{api,oauth,signing,store,core}/src` respectively.
  Server means `apps/signxline/src`, C means `apps/console`, U means C/src. Add modules to parents.
  DB(name) creates `crates/signxline-store/migrations/{sqlite,postgres}/NNNN_console_<name>.sql`.
  Take consecutive next free numbers on main at merge. Set the first-line oldest-server floor per CONTRIBUTING.
  DB also changes B/lib.rs, B/{sqlite,postgres}/mod.rs and Tx forwarding in
  `crates/signxline-api/tests/common/mod.rs`. Use existing ID and UTC types, BLOB/bytea hashes,
  integer counters, TEXT JSON, required columns unless marked ?, primary keys in parentheses.
  Index expiry and scope. Test upgrade and rollback of failed writes on both engines.
- Private paths below follow `/console/api/`. E means `envelopes/{id}`. Use JSON camelCase,
  opaque string IDs, UTC instants, integer page numbers and quoted decimal edit validators.
  Each Rust operation named **op X(I → O)** below means
  `async fn X(ctx: &mut Context<'_>, input: I) -> Result<O, ApiError>`.
  Context holds checked identity, state, clock instant and current `&mut dyn Tx`.
  Define Context in A/console/mod.rs. Use axum::response::Response for binary replies.
  Put new UI helpers in the named TS file or U/api.ts when only Vue files are listed.
  For new op methods add their serde types beside them and mirror the public projection in U/api.ts.
  Wire names denote new Rust serde structs and same-name TS interfaces. Braces list exact members.
  Strings by default, flags boolean, counts, dimensions, orders and days numeric, [] arrays, ? optional.
  A client **call x(I → O)** means `function x(input: I): Promise<O>` in the named TS file.
  Unit () means no body and TS void. Each private data route adds explicit Axum wiring in A/console/mod.rs
  and a typed wrapper in U/api.ts. Reject extra members. Never dispatch an arbitrary path.
- Keep REST host, bearer and signature checks. Recheck active identity, login or visit, membership,
  role, resource and every affected dependency on reads and at commit. Use Viewer. Sender sees own,
  Admin sees the account. Show owner. Attribute work to actor. No browser credentials or edits in storage.
  Bind requests after session discovery to X-Console-Account and a random X-Console-Scope from session.
  Exact Origin and session synchronizer X-Console-CSRF on every write including upload and logout.
  Rotate secrets on entry and switch. GET side effects only for ticket entry, OAuth logout, expiry and access records.
- Use the OAuth host alone. CSP `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.
  Only Task 24 may relax framing. Private replies including errors use no-store, no-referrer and nosniff.
  No CORS, remote assets, analytics, service worker or uploaded HTML responses. Redact paths containing tickets,
  callback queries and cookies at ingress. Never log secrets, field values, mail bodies or file contents.
  Use isolated text, visible control escapes, system fonts and validated numeric CSS properties.
- Preserve A/write.rs version checks, audit, mail and Connect atomicity. Record actor, account, owner,
  client if any, visit kind, request ID, affected IDs and version. Append access events separately.
  No success record on rollback. Refuse frozen bulk sources and queued copies even in visits.
  Permit existing previews only. Unknown dependencies lock the draft. Patch named rows only.
- One semantic order down to 320 CSS pixels. Only the PDF pans both ways. WCAG 2.2 AA.
  Aim for 44 CSS pixels, minimum 24 or equivalent spacing. Contrast 4.5:1 normal, 3:1 large and controls.
  Pair colours with names and symbols. Provide keyboard and tap equivalents, visible focus, skip links,
  headings, landmarks, labels, focus return, polite status and a focused linked error summary.
  Respect reduced motion. Allow paste and password managers. Use keyed English, whole messages,
  plurals, lang, English fallback and Intl. Show local IANA zone, offset, UTC detail and original schedule zone.
  Use server due instants. Never mirror page coordinates.
- Write each named failing test first. Run its command before and after. **R name** means
  `cargo test -p signxline-api --test console sqlite::name` in new `crates/signxline-api/tests/console.rs`
  (extend after Task 1). Use on_both_databases! and mount the real OAuth and API routers. Pair SQLite with a PostgreSQL case
  selected separately on GitHub or by the director. **V name** means
  `cd apps/console && npm test -- -t name` in U/<name>.test.ts.
  **P name** means `cd apps/console && npx playwright test -g name` in C/e2e/<name>.spec.ts.
  Create these test files on first use. Run make lint from root for each task. Require all named assertions.
  Use fake clocks, explicit transaction barriers, injected failures and recorded requests. Never assert elapsed time.
  No local PostgreSQL, containers or full suites for the builder. Record skips. Delegate infrastructure checks
  to Actions or the director. Split new CI jobs below 15 minutes including setup.

## Review Focus

1. A stale tab writes into someone else's account. Task 4 tests `old_tab`.
2. A lost reply sends twice or destroys newer edits. Tasks 8 and 17 test `lost_save` and `one_send`.
3. A signature lands on the wrong page or box. Task 15 tests `same_box`.
4. A correction invites the wrong person. Task 18 tests `correct_mail`.
5. A restricted application link leaks files or authorizes extra changes. Tasks 20 and 21 test `denied_cells` and `one_open`.

### Task 1 — Sign in and see one real list (890 lines)

**Files** Create A/console/{mod,session}.rs, O/console.rs, DB(login), C/{package.json,package-lock.json,index.html,tsconfig.json,vite.config.ts}, U/{main.ts,App.vue,api.ts}.
Change O/{routes,authorize,login,totp_step}.rs, A/{lib,guard,list}.rs, Server/server.rs. Test R first_list.

**Interfaces** Consume LoginSession, Viewer and Tx::list_envelopes(account: AccountId, viewer: &Viewer, filter: &EnvelopeFilter) returning (Vec<EnvelopeRow>, u64) on success.
Produce `pub fn console_router(state: Arc<ApiState>) -> Router`, GET /console/login and /console/.
GET session, op session(() → Session), call session(() → Session), Session{scope,account?,name?,csrf}.
GET envelopes, op browse(() → Listing), call browse(() → Listing), Listing{rows:Summary[]}, Summary{id,subject,owner,status}.
console_pending(id_hash), session_hash, expires_at, destination. console_grant(secret_hash), scope unique, session_hash FK login_session.session_hash ON DELETE CASCADE, user_id, account_id?, expires_at.

- [ ] first_list signs in as Pat with two owners. Expect 303 to /console/, account 42 and only Pat's Lease. Wrong pre-cookie and reuse issue zero grants.
- [ ] Use an integration harness mount and Vite output fixture for this slice. Match signing-ui tools. Render session then first 50 visible rows.
  Keep integration-bound auth_request intact. Dispatch by stored pending kind before client lookup.
  Reuse pre-login binding (10 minutes), password limits, session rotation and TOTP rebind. Only destination key console.
  Lock and consume once after active user and factor checks. Select valid default else lowest account ID.
  Set random 256-bit __Host-signxline_console, Secure HttpOnly SameSite=Lax Path=/, hash only in DB.
  Derive CSRF from secret with separate domain. Inherit exact eight-hour login expiry. No idle limit.
- [ ] Run R first_list and `cd apps/console && npm ci && npm run build`. Expect two data reads and no consent, client, code or refresh family.

### Task 2 — Embed and protect the shell (700 lines)

**Files** Create A/console/assets.rs, crates/signxline-api/build.rs, C/scripts/licenses.mjs.
Change crates/signxline-api/Cargo.toml, Makefile, Dockerfile, C/vite.config.ts, Server/telemetry.rs, NOTICE, .github/workflows/{ci,plan-branch,release}.yml. Test R shell_assets.

**Interfaces** Consume S/assets.rs and crates/signxline-signing/build.rs as patterns.
Produce `fn asset(name: &str, gzip: bool) -> Option<&'static [u8]>` and GET /console/assets/{name}.
GET /console/ returns HTML. No new data interface.

- [ ] shell_assets expects identical decompressed bytes, immutable hashed names, 404 for unknown assets and /console/fake, unchanged OAuth and REST routing.
- [ ] Build locked npm before Cargo. Embed index plus plain and gzip manifest. Fingerprint sources, lock and config.
  Fail stale or missing release output. Dev without output gives 503 and build instructions.
  Attach host, privacy and CSP rules including error paths. Scrub ingress before tracing.
  Inventory direct and transitive packages, tools, fonts and icons by version, provenance, licence and notices.
- [ ] Run R shell_assets, `node apps/console/scripts/licenses.mjs` and `make console` (new locked build target).
  Verify missing and stale inputs fail in isolated release fixtures on CI. Binary needs no Node.

### Task 3 — Complete authentication and policy (740 lines)

**Files** Create A/console/policy.rs, DB(access), U/Session.vue. Change O/{console,authorize,consent,logout,cleanup}.rs, A/console/session.rs, U/App.vue. Test R factor_gate, V session.

**Interfaces** Consume Session. Add accounts:MembershipInfo[], rights:string[], maxBytes:number, maxFiles:number.
MembershipInfo{id,name,role}. Produce op authorize_console(Resource → Authority), Resource{envelopeId?,operation},
internal Authority{viewer:Viewer,account:Option<Account>,scope:String}. POST logout {} → (), op logout(() → ()), call logout(() → ()).
console_access(event_id), at, kind, outcome, actor_id?, account_id?, owner_id?, client_id?, visit_kind?, request_id?, envelope_id?, affected_ids, version?.

- [ ] factor_gate rejects wrong host, missing Origin, forged CSRF and a factor added before issue. At login+8h expect 401 even after TOTP at +2m.
  GET /logout and /oauth/logout and protected POST each invalidate both cookies' authority. OAuth consent still requires its own pending request.
- [ ] Centralize checks and append-only denials. Clear cookies on logout. Purge expired pending rows.
  With zero memberships show only sign-out. On session loss clear private state and check rights before reopening.
  Enable normal shell and list after tests. Keep login forms on OAuth pages.
- [ ] Run R factor_gate and V session. Expect zero private rows after logout and no list request without membership.

### Task 4 — Switch without carrying work across accounts (510 lines)

**Files** Create U/switch.ts. Change A/console/{session,policy}.rs, U/{Session.vue,api.ts}. Test R old_tab, V switching.

**Interfaces** POST account AccountChoice{accountId} → Session, op switch_account(AccountChoice → Session), call switchAccount(AccountChoice → Session).
Produce `function mayLeave(dirty: boolean, abandon: boolean): boolean`.

- [ ] old_tab switches 42 to 43 at hour 7. Old scope with new cookie fails. Old cookie fails. New grant dies at hour 8.
  Remove membership or demote Admin before commit. Expect no foreign row or write.
- [ ] Require saved changes or explicit loss. Rotate grant, scope and CSRF atomically with switch access row.
  Abort reads, clear views and caches and reload list. Stale tabs must reload. Never retry in another account.
- [ ] Run R old_tab and V switching. Dirty plus no abandonment stays on 42. Clean switch shows only 43.

### Task 5 — Filter and page in SQL (690 lines)

**Files** Create U/List.vue, U/strings.ts. Change A/{list,folders}.rs, A/console/mod.rs, B/{envelopes,sqlite/mod,postgres/mod}.rs, U/App.vue. Test R list_page, V listing.

**Interfaces** Replace browse input with ListQuery{folder?,status?,from?,to?,offset:number} as GET query.
Add nextPeople:string[], changedAt to Summary and total:number to Listing.
GET folders, op folders(() → Folders), call folders(() → Folders), Folders{names:string[]}.

- [ ] list_page seeds 51 visible drafts, one foreign and one recycled. Expect 50 then 1, ties by ascending ID, no duplicates. Filter date range [from,to) and status together.
- [ ] Extend shared list selection with last_status_at descending until Task 7 adds edit_changed_at. Preserve REST defaults. Batch next people.
  Default All excludes bin. Offer draft, inbox, sentitems, recyclebin. Lazy-load folder details so initial load stays two calls.
  Show account name and ID, owner, next people, status and date. Add Previous, Next, Refresh and empty state.
- [ ] Run R list_page and V listing. Clearing filters returns page one. Empty page shows no stale rows.

### Task 6 — Follow progress and retrieve evidence (810 lines)

**Files** Create A/console/read.rs, U/Progress.vue. Change A/{audit,download,complete}.rs, U/List.vue. Test R evidence, V progress.

**Interfaces** GET E, op snapshot(Id → Snapshot), call snapshot(Id → Snapshot), Id{id}.
Snapshot{id,owner,status,subject,message,rights:string[],turns:Turn[],completion,files:FileInfo[]},
Turn{order:number,name,state}, FileInfo{id,name,kind,signed:boolean}.
GET E/history, op history(Id → History), call history(Id → History), History{events:EventInfo[]}, EventInfo{at,kind,actor}.
GET E/files/{file}, op download(FileKey → Response), call download(FileKey → Blob), FileKey{id,file}. Use document ID, combined or certificate.

- [ ] evidence checks pending, retrying, operator intervention and completed. Certificate unavailable before completion. Two refreshes change seal budget by zero.
- [ ] Read one consistent snapshot. Reuse evidence eligibility, safe attachment streaming and audit checks.
  Remove separators, CR and LF. Record download access. Show working copies distinctly. Group turns by order.
  Open non-drafts here and drafts in read-only detail until Task 9.
- [ ] Run R evidence and V progress. Completed individual, combined and certificate bytes match REST. Revoked owner access yields no bytes.

### Task 7 — Separate editable state from preparation (780 lines)

**Files** Create DB(revision), A/console/revision.rs. Change B/envelopes.rs, A/{write,jobs}.rs, A/console/read.rs, U/api.ts. Test R edit_counter.

**Interfaces** Add envelope.edit_revision BIGINT default 1 and envelope.edit_changed_at nullable UTC with fallback to last_status_at.
Add Snapshot.revision:string, locks:Lock[], Lock{kind,id,reason}. Produce op check_revision(Precondition → ()), Precondition{id,revision?}.

- [ ] edit_counter starts at 1. REST subject update gives 2. Preparation changes version only. Move gives 3. Route change gives 4.
- [ ] Centralize increments in the versioned update path. Mark preparation explicitly including failure.
  Audit every direct writer. Use -- oldest-server: this to exclude writers unaware of revisions.
  Order by the later of edit_changed_at and last_status_at. Read snapshot under one lock or retry on changed version.
  Return editable validator separately from volatile preparation. Compare inside transaction. Missing gives 428, mismatch 412.
- [ ] Run R edit_counter. A preparation-only race reloads and validates again with revision 2.

### Task 8 — Save one atomic batch exactly once (860 lines)

**Files** Create DB(receipt), A/console/{receipt,edit}.rs. Change A/{write,jobs}.rs, U/api.ts. Test R lost_save.

**Interfaces** console_receipt(actor_id,account_id,scope,request_id), digest, result_kind, result_id, revision?, expires_at.
PATCH E Batch{edits:Edit[]} → Saved{ref:Receipt,snapshot:Snapshot}, Edit{op,value} initially setSubject or setMessage.
GET receipts/{requestId} → Receipt{kind,id,revision?}. Produce op apply_batch(Batch → Saved), op receipt(RequestKey → Receipt),
RequestKey{requestId}. Call save(SaveRequest → Saved), SaveRequest{id,revision,requestId,batch:Batch}, call receipt(RequestKey → Receipt).
Transport sends If-Match and X-Request-ID. Context carries route IDs and headers.
Use the same transport on review, changes to existing drafts and actions. Upload preconditions travel outside multipart.
For account, logout, step and finish generate request IDs too. Keep rotation, revocation and first-exit rules ahead of replay.
Scope receipts to live authority only. Never return a rotated secret from a receipt.

- [ ] lost_save drops reply after commit at revision 2. Prepare then retry identical bytes with revision 1.
  Expect original reference, one edit audit and one set of Connect effects. Different body gives 409. Foreign scope GET gives 404.
- [ ] Apply to every subsequent draft mutation, upload and action. Generate random IDs. Lock scope and serialize inserts.
  After current access checks compare digest of method, target, body and precondition before checking eligibility or revision.
  Replay reference and fresh authorized state. Only misses run. Store result with effects for 24 hours. Sweep expired rows.
  Validate full batch before updating email_subject and email_blurb. Inject rollback before commit and verify no receipt or effects.
- [ ] Run R lost_save. Race identical inserts and two different edits at one revision. Expect one write in each race and 412 for the competing edit.

### Task 9 — Serialize saves and resolve conflicts (720 lines)

**Files** Create U/{Draft.vue,Conflict.vue,queue.ts}. Change U/{App.vue,switch.ts,api.ts}. Test V queue.

**Interfaces** Consume SaveRequest, Saved and receipt. Produce `function enqueue(id: string, edits: Edit[]): void`,
`function flush(id: string): Promise<Saved | undefined>`, `function reapply(fresh: Snapshot, selected: Edit[]): Promise<void>`.

- [ ] queue types A then AB before blur. Hold reply, type ABC. Expect AB against 1 then ABC against 2.
  Return 412. Expect zero further writes until selection. Deleted target and locked draft allow zero reapplications.
- [ ] Show Unsaved, Saving, Saved, Failed. Coalesce typing. Flush valid blur, drop, keyboard completion, Apply,
  step change and Save. Guard navigation and switch. Warn on dirty close. Reload acknowledged data only.
  Compare fresh and local side by side. Validate selected changes against fresh IDs. Never reuse deleted IDs.
  Show progress for sent, voided or recycled work. Clear on access loss.
- [ ] On uncertainty read receipt then reload. Within 24 hours retry identical bytes only on 404.
  Require new decision after retention. Never auto-repeat uncertain send.
- [ ] Run V queue. Simulate offline, lost response, reload and explicit abandonment. Expect no duplicate PATCH.

### Task 10 — Stage files and commit the first draft (890 lines)

**Files** Create DB(upload), A/console/upload.rs, U/New.vue. Change A/{intake,envelopes,jobs,write}.rs, U/App.vue. Test R stage_once, V firstFile.

**Interfaces** console_upload(handle_hash), actor_id, account_id, scope, envelope_id?, blob_id, name, media_type, byte_count, expires_at.
POST uploads multipart file and optional envelopeId → Stage{handle,name,expiresAt}.
POST envelopes CreateDraft{handle} → Saved. Produce op stage(Received → Stage), op create_draft(CreateDraft → Saved).
Call upload(UploadRequest → Stage), UploadRequest{file:File,envelopeId?,revision?,requestId}, call createDraft(CreateRequest → Saved), CreateRequest{handle,requestId}.

- [ ] stage_once rejects oversized streams, mismatched content, foreign account, actor and draft. At +1h handle fails.
  A fresh lease.pdf creates one created draft with subject lease.pdf. Reuse under another request ID fails.
- [ ] Stream through intake with count, format and content checks before conversion. Use account blob protection.
  Bind initial handle to creation only. Later stages require draft rights and validator. Lock consumption with creation or attachment.
  Keep recoverable opaque handle in the receipt via server derivation from scope and request ID. Clean failed and expired blobs.
- [ ] Run R stage_once and V firstFile. New starts locally. Show ID and Saved only after commit. Failed upload leaves no envelope.

### Task 11 — Prepare mixed files once (840 lines)

**Files** Create A/console/preparation.rs. Change A/{jobs,prepare,envelopes,write}.rs, A/console/read.rs, U/Draft.vue. Test R mixed_prepare, V preparation.

**Interfaces** Consume `async fn prepare_job(state: &ApiState, payload: &Value) -> Result<(), JobFailure>`.
Add Snapshot.documents:DocumentInfo[], DocumentInfo{id,name,revision,state,error?,remedy?,pages:number}.
Produce op preparation(Id → Vec<DocumentInfo>), `function canReview(documents: DocumentInfo[]): boolean` in U/api.ts.

- [ ] mixed_prepare uses PDF plus local HTML. Expect two originals, two ready working documents and zero repeat conversions at send.
  Change converter, source or options separately. Each invalidates reuse. Missing last page prevents reuse.
- [ ] Remove whole-job non-PDF skip. Share send conversion, build identity and complete page checks.
  Run bounded work outside transaction with existing remote restrictions. Recheck version and freeze before publishing.
  Discard stale output. Preserve D-0149 failure, block and audit. No independent preview candidate.
- [ ] Run R mixed_prepare and V preparation. Failed conversion names file and remedy. Waiting and failed both disable review.
  Race send and job with barriers. One current page set survives. Changed pages require new review.

### Task 12 — Change documents without orphaning fields (760 lines)

**Files** Create A/console/dependencies.rs, U/Documents.vue. Change A/{documents,write}.rs, A/console/edit.rs, U/{Draft.vue,api.ts}. Test R file_dependencies, V documents.

**Interfaces** Extend Edit union with {op:"addFile",handle}, {op:"orderFiles",ids:string[]},
{op:"replaceFile",id,handle,deleteIds:string[]}, {op:"removeFile",id,deleteIds:string[]}.
Add Snapshot.dependencies:Dependency[], Dependency{parent,id,source,protected:boolean}.
Produce op validate_dependencies(Batch → ()), `function affected(id: string, rows: Dependency[]): string[]`.

- [ ] file_dependencies replaces a failed file, reorders [2,1] and removes 2. An omitted dependent ID refuses the entire batch.
  Anchor, imported form and generated template dependencies block destructive changes even with deleteIds.
- [ ] Show counts and exact IDs. Require explicit ordinary field deletion or valid reassignment in the batch.
  Recheck protected rows and required signatures against final state. Invalidate changed previews and enqueue preparation.
- [ ] Run R file_dependencies and V documents. Stale handle changes no order. Accepted replacement returns fresh revision and waiting.

### Task 13 — Edit people and routing (810 lines)

**Files** Create A/console/people.rs, U/People.vue. Change A/{recipients,visibility,write}.rs, A/console/{edit,read}.rs, U/{Draft.vue,api.ts}. Test R people_rules, V people.

**Interfaces** Add Snapshot.people:Person[], Person{id,kind,name,email,order:number,embedded:boolean,eligible:boolean,role?,hasCode:boolean}.
Edit variants {op:"person",id?,kind,name,email,order:number,accessCode?}, {op:"removePerson",id,deleteIds:string[],assign:Assignment[]},
Assignment{fieldId,ownerId}. Produce op edit_people(Batch → Vec<Person>), `function turns(people: Person[]): Person[][]`.

- [ ] people_rules orders signer Mina 1, copy Jo 1 and certified delivery Sam 2. Expect groups [2,1].
  Reject 0, a copy as field owner and a signer without document access. Omitted code remains unchanged.
- [ ] Reuse recipient checks. Expose incomplete roles and resolve before send. Never return or submit masked codes.
  Apply dependency review from Task 12. Keep protected identities, routing and visibility pairs. Recheck reassignment.
- [ ] Run R people_rules and V people. Reopen and compare IDs, names, order, subject and message. Removing and re-adding cannot evade locks.

### Task 14 — Notices and workflow locks (820 lines)

**Files** Create A/console/workflow.rs, U/Workflow.vue. Change A/{notices,workflow,visibility,jobs,write}.rs, A/console/{policy,edit,read}.rs, U/{api.ts,Draft.vue}. Test R bulk_lock, V notices.

**Interfaces** Edit {op:"notices",value:Notice}, Notice{defaults:boolean,remind:boolean,delay:number,repeat:number,expire:boolean,days:number,warn:number}.
Add Snapshot.notice:Notice, defaults:Notice, workflow:WorkflowInfo.
WorkflowInfo{host?,signer?,access:AccessPair[],pause?,delay?,scheduledAt?,zone?,bulk?,branches:string[],due:string[],phase},
AccessPair{personId,documentId}. Produce op workflow_info(Id → WorkflowInfo), `function localInstant(utc: string, zone: string): string`.

- [ ] bulk_lock freezes source and queued copy between read and commit. Deny upload, job publication, new preparation,
  edits, moves and actions. Permit existing preview. Settle last copy and expect source editable.
- [ ] Map to NotificationInput. Show effective defaults, first delay, zero repeat once and zero warning none.
  Show protected details and reasons. No rule changes, resume, host session, bulk run or reschedule.
  Compare stored rules, identities, visibility and due work before and after subject-only edit on Plan 2.1 and 2.2 fixtures.
- [ ] Run R bulk_lock and V notices. Invalid days roll back. Across DST display server UTC instant, local offset and original zone.

### Task 15 — Display pages and existing placements (890 lines)

**Files** Create apps/page-layout/{package.json,index.ts,vectors.json}, A/console/pages.rs, U/{pages.ts,Pages.vue}.
Change apps/signing-ui/src/fields/layout.ts, both UI package.json and lockfiles, Dockerfile, A/pages.rs, U/Draft.vue. Test R page_window, V same_box.

**Interfaces** GET E/pages?documentId=1&start=1 → WindowInfo{pages:PageInfo[]},
PageInfo{number:number,width:number,height:number,widths:number[],placements:PlacementInfo[]},
PlacementInfo{id,source,query?,missing:boolean,box:Box}, Box{x:number,y:number,width:number,height:number}.
GET E/image?documentId=1&page=1&width=960&revision=r → image/png.
Produce op page_window(PageQuery → WindowInfo), call pages(PageQuery → WindowInfo), PageQuery{id,documentId,start:number},
op image(ImageQuery → Response), call image(ImageQuery → Blob), ImageQuery{id,documentId,page:number,width:number,revision}.
Share `function imageWidth(width: number, ratio: number): number`, `function scale(box: Box, factor: number): Box`
and `function pagePoint(pointer: number, edge: number, extent: number, displayed: number, grab: number): number`.

- [ ] same_box tests nonzero crops and rotations 0,90,180,270. Pointer 170 minus edge 20 on 300 CSS pixels
  over 600 units minus grab 10 gives 290. Compare inverse, signer overlay and finished PDF fixture.
- [ ] Extract pure helpers only. Share vectors and signer catalogue format. Bundle separately.
  Server swaps displayed crop extents once. Top left, right and down, 1/72 inch, one-based within stable document.
  Reserve aspect ratio. Offer fit, zoom and jump by document, page or field. Describe file, page and size.
  Show all repeated anchor matches, missing required sources, imported and generated provenance read-only.
- [ ] Fetch at most 100 sizes, current and adjacent PNGs only. Use 480/960/1600 server plans including cached widths.
  Key by account, envelope, document revision, document, page and width. Two in flight, three retained.
  Abort obsolete requests, drop stale results, release bitmaps and URLs. Honor Retry-After. Reduce or omit neighbours first.
  Cap planned pixels at 10 million per opening or jump. Refuse impossible pages with explanation.
- [ ] Run R page_window, V same_box and `make signing-ui-test signing-ui-size`. Expect metadata without image bytes and no second rotation.

### Task 16a — Place a single field (790 lines)

**Files** Create A/console/fields.rs, U/{gesture.ts,FieldList.vue}. Change A/{tabs,visibility}.rs, A/console/edit.rs, U/{Pages.vue,api.ts}. Test R field_box, V gesture.

**Interfaces** Add Snapshot.fields:FieldInfo[], FieldInfo{id,type,ownerId,label,documentId,page:number,box:Box,source}.
Edit {op:"place",id?,type,ownerId,documentId,page:number,box:Box}.
Produce op place(Batch → Vec<FieldInfo>), `function commitBox(box: Box, page: PageInfo): Box`.

- [ ] gesture compares mouse, tap and keyboard at zoom and scroll. Right adds 1, Shift+Right adds 10.
  Escape and 20 pointer moves save zero. Release saves once. 10.49 becomes 10 and 10.5 becomes 11.
- [ ] Pick eligible owner and type. Use server defaults. Capture palette or handle pointer. Allow touch scroll elsewhere.
  Offer tap then tap, Add at centre, page picker, exact inputs and enlarged handles. Round once on commit.
  Check positive dimensions and full fit. Show existing edge adjustments while preserving untouched raw coordinates.
  Link ordered list with person, type, label, page and position. Announce result.
- [ ] Run R field_box and V gesture. Reject overflow by one unit, invisible owner and derived edits. Return canonical ID and geometry.

### Task 16b — Properties, duplication and validation (850 lines)

**Files** Create U/{Properties.vue,properties.ts}. Change A/console/{fields,dependencies}.rs, A/tabs.rs, U/{FieldList.vue,api.ts}. Test R field_types, V properties.

**Interfaces** Consume K/tabs/{mod,numerical}.rs TabInput rules. Add FieldInfo.props:Properties.
Edit {op:"properties",id,ownerId,label,props:Properties}, {op:"duplicate",id,box:Box}, {op:"delete",id}.
Properties{required?:boolean,font?,size?:number,scale?:number,text?,decimal?,lower?,upper?,checked?:boolean,group?,options?:Choice[]},
Choice{name,value,selected:boolean,box?:Box}. Produce op properties(Batch → Vec<FieldInfo>), `function applicable(type: string): string[]`.

- [ ] field_types exercises each §4 type through create, edit, duplicate with fresh IDs and delete.
  Reject scale 0.49 and 2.01, two radio defaults, duplicate radio values, 13-unit marks and out-of-range decimals.
- [ ] Offer sign and initial scale 0.5–2 and initial dimensions. Explain read-only values for date signed, full,
  first and last name, email address, company and title. Validate text, email, number and date initial values.
  Include numerical bounds, note text, checkbox state, ordered list names, values and default.
  Keep named radio group together with positioned 12-unit options. Restrict font, size and optionality by type.
- [ ] Run R field_types and V properties. Show overlap for acknowledgement. Reject clipped text down to six points at review.
  Omit undo, redo, multi-select and alignment.

### Task 17a — Preview actual effects (800 lines)

**Files** Create A/console/review.rs, U/Review.vue. Change A/{envelopes,write,complete}.rs, K/mail.rs, S/deliver.rs, U/Draft.vue. Test R review_mail, V review.

**Interfaces** Consume K/mail.rs `pub fn mails(before: Option<MailSide<'_>>, after: MailSide<'_>, resend: bool) -> Vec<Mail>`.
POST E/review Proposal{action,reason?,folder?,changes?:Correction[],resend?:boolean} → Review.
Correction{id,name,email,order:number}. Review{token,delivery:Delivery[],mail:MailInfo[],warnings:string[],errors:Problem[],deadlines:string[]}.
Delivery{id,order:number,method,subject,body,completionCopy:boolean}, MailInfo{name,email,kind,when}, Problem{target,path,message}.
Produce op review(Proposal → Review), call review(ReviewRequest → Review), ReviewRequest{id,revision,proposal:Proposal}.

- [ ] review_mail sets envelope subject Lease, override Private, embedded Mina, active Jo and later Sam.
  Expect Jo now with Private, Sam later with Lease, Mina application-only, zero mail jobs and no audit mutation.
- [ ] Flush and await readiness. Use shared pure message resolution from delivery in core. Simulate the transition on locked state.
  Show files, fields, roles, restrictions, delivery turns, errors linked to targets and due work.
  Mark completion mail for sender and addressed non-embedded recipients including qualifying copies.
  Bind token to scope, revision, proposal, prepared content, placements, warnings and normalized effects.
- [ ] Run R review_mail and V review. Missing role or required anchor blocks confirmation. Preview writes no business rows.

### Task 17b — Send or schedule once (780 lines)

**Files** Create A/console/actions.rs, U/actions.ts. Change A/{envelopes,workflow,write}.rs, A/console/review.rs, U/{Review,Progress}.vue. Test R one_send, V schedule.

**Interfaces** POST E/actions/{action}, initially send. Confirmation{proposal:Proposal,token,acknowledged:string[]} → Saved.
Produce op confirm(Confirmation → Saved), call confirm(ActionRequest → Saved), ActionRequest{id,revision,requestId,action,confirmation:Confirmation}.

- [ ] one_send loses reply after commit then replays. Expect one send audit, one active invitation and one configured Connect event.
  Before-commit fault leaves all three counts zero. Changed placement or mail after review forces new review.
- [ ] Require matching path and proposal, validator and overlap acknowledgements. Recompute under lock after receipt miss.
  Run full source, field, routing and workflow validation. Refusal preserves created state. Success opens progress.
  For scheduled draft label Schedule delivery with zone and pause. Reject time passed during review.
- [ ] Run R one_send and V schedule. Scheduled status is sent. Zero invitations and deadlines until both gates release.
  Show scheduled, paused, invited and completed separately. No second send.

### Task 18 — Correct, resend or void (820 lines)

**Files** Create U/Correct.vue. Change A/{recipients,write}.rs, A/console/{review,actions}.rs, U/{Progress,Review}.vue. Test R correct_mail, V correction.

**Interfaces** Extend Proposal.action and confirm to correct, resend, void. Use changes and resend for correct and reason for void.
Produce op correct(Proposal → Saved), `function differences(before: Person[], after: Correction[]): Correction[]` in U/actions.ts.

- [ ] correct_mail changes active A's address, leaves active B unchanged and activates C.
  Apply invites A and C only. Apply and resend invites A, B and C once each. Embedded recipients get none.
- [ ] Stage old and new name, address and positive order locally for unacted people only. Cancel drops all.
  Confirm unavoidable invitations. Revalidate actions, route and link invalidation atomically. Preserve signed fields and files.
  Preview standalone resend and void. Require reason and warn that signing stops.
- [ ] Run R correct_mail and V correction. Race signing with correction. Signing first prevents changes.
  Correction first invalidates obsolete link. Cancel queues zero mail. Blank reason refuses void.

### Task 19 — Recycle and restore (580 lines)

**Files** Create U/Move.vue. Change A/{folders,jobs}.rs, A/console/{read,actions,review}.rs, U/{List,Progress}.vue. Test R bin_race, V moves.

**Interfaces** Extend confirm with move to recyclebin and restore to inbox or sentitems via Proposal.folder.
Add Snapshot.purgeAt?. Produce op move_envelope(Proposal → Saved), `function canRestore(snapshot: Snapshot): boolean` in U/actions.ts.

- [ ] bin_race tables created, sent, delivered, completed, declined, voided and completion in flight against K/envelope.rs and D-0004.
  Open work becomes voided. Restore leaves it voided. Pending completion refuses recycling.
- [ ] Confirm bin warning and full mail list. Compute purge eligibility from retention. Require restore before edit.
  Use existing move transition. Restore drafts via inbox target and display actual draft folder.
- [ ] Run R bin_race and V moves. Purge first gives missing. Restore first defeats stale purge. Neither restarts signing.

### Task 20 — Enforce visit settings internally (840 lines)

**Files** Create A/console/{settings,permissions}.rs, U/rights.ts. Change A/console/{policy,dependencies}.rs. Test R denied_cells, V rights.

**Interfaces** Produce `fn parse_settings(input: &Value, kind: VisitKind) -> Result<Settings, ApiError>`,
op check_changes(Batch → ()), `function allowed(rights: string[], operation: string): boolean`.
VisitKind variants Sender, Edit, Correct, Console. Settings JSON uses §5 names below. Session gains step?, rights as narrowed operation names.

- [ ] denied_cells generates one direct request and one resulting-row check per denied §5 cell across Prepare, Tagger,
  Correct and account. Expect no mutations including defaults, dependent deletes, document swaps and remove/add bypasses.
- [ ] Parse string booleans. Default startingScreen Prepare, recipient aliases Prepare, tagging aliases Tagger.
  H=showHeaderActions, R=recipientSettings.showEditRecipients, D=documentSettings.showEditDocuments,
  showBackButton and showDiscardAction all default true. Apply normal rights first. Deny unlisted work.
- [ ] Account alone has list, new, history, files, moves, restore, void and standalone resend. All can read target,
  existing pages and review permitted work. Sender/edit Prepare allows D documents, people and messages including notices.
  Tagger requires H+D documents, H+R people, H messages. Placement and single geometry need Tagger.
  Without H+R require existing eligible owner and server defaults. Properties, defaults, duplication, deletion,
  ownership and cascades need H+R at Tagger plus parent rights. Cross-document moves need document rights.
  Discard needs showDiscardAction and warning. Send allowed unless redirect. Correct only allows §3 correction
  at Prepare or H+R at Tagger, including optional resend. Reject trapped correction starts.
  No visit can switch, undo or modify protected workflows.
- [ ] sendButtonAction defaults send. redirect requires sender/edit Tagger start and no Back. Continue saves and exits.
  Reject direct send. backButtonAction defaults previousPage. redirect cancels. Accept only false for showContactsList,
  showBulkSend, showEditDocumentVisibility and showEditPages. Accept empty lockToken, taggerSettings.paletteSections
  default, paletteDefault custom and templateSettings.showMatchingTemplatesPrompt either string boolean as inert hints.
  Reject showEditMessage, nonempty locks and unsupported settings with 400 NOT_IMPLEMENTED_IN_THIS_RELEASE and path.
- [ ] Run R denied_cells and V rights. Hidden controls and denied server operations agree even when Review inherits entry rights.

### Task 21 — Redeem once and isolate visits (880 lines)

**Files** Create DB(visit), A/console/visit.rs. Change B/oauth.rs, A/console/{policy,session}.rs, Server/{admin,seed}.rs and IntegrationKey constructors. Test R one_open.

**Interfaces** Add integration_key.disabled boolean default false and IntegrationKey.disabled:bool.
console_ticket(ticket_hash), issuer_id, client_id, account_id, kind, target_id?, settings, return_url?, expires_at.
console_visit(id), secret_hash, issuer_id, client_id, account_id, kind, target_id?, settings, return_url?, start_step, current_step, started_at, last_active_at.
Produce op issue(TicketInput → ViewUrl), TicketInput{kind,accountId,envelopeId?,settings:Settings,returnUrl?}, ViewUrl{url}.
Internal GET /console/open/{ticket}, op redeem(Ticket → Response), Ticket{ticket}. No TS secret handling.

- [ ] one_open races two openers. Expect one 303 to /console/visit/{id}/ and one 410. Unknown or age 10m gives 410.
  Expired issuing bearer permits redemption. Disabled or missing client, revoked role and invisible target fail.
- [ ] Generate 256-bit random ticket. Hash only. Atomically consume and create visit after fresh authority and state checks.
  Append issue, redemption and denial records. Bind random Secure HttpOnly Lax cookie to visit path and ID,
  separate synchronizer secret, duplicate cookie rejection. Ignore login, normal grant and other visits.
- [ ] Run R one_open. Check each read and write including images, downloads and receipts. Cross-target access returns no data.
  Treat account target only as start. End authority immediately on revocation. Keep public routes disconnected. Use constant-time secret checks.

### Task 22 — Serialize steps, expiry and exit (850 lines)

**Files** Create DB(exit), A/console/exit.rs, U/visit.ts. Change A/{views,jobs}.rs, A/console/{visit,actions,policy}.rs. Test R first_exit, V exit.

**Interfaces** Under /console/visit/{id}/api/ mirror permitted operations.
POST step StepChange{direction} → Session, POST finish Finish{outcome} → Exit, GET exit → Exit{redirect?}.
Produce op step(StepChange → Session), op finish(Finish → Exit), op exit(() → Exit), calls step, finish and exit with same pairs.
console_exit(visit_id), secret_hash, deadline, redirect. Add Saved.exit?:Exit.
Extract `fn callback(url: &str, event: &str, envelope_id: Option<&str>) -> String` behind existing return_to.

- [ ] first_exit races cancel with final action. Only first result survives. At idle 30m or total 2h record sessionEnd on first late request.
  Retrieve fixed redirect at end+299s. At +300s or with wrong cookie return none. Revocation creates no redirect.
- [ ] Lock visit before actions. Allow Prepare forward, permitted Back only, previousPage cancels without predecessor.
  Review retains step. Use POST step with direction activity for idle warning extension within absolute limit. Never renew on exit.
  Accept explicit save or cancel only where allowed. Derive send for send, schedule and apply with resend,
  save for Continue and apply alone, cancel for discard, error for unrecoverable failure. Autosave and recoverable errors stay.
- [ ] End in same commit as final effect. Replace live row with only recovery fields for five minutes from actual end.
  Expire by sweep too. Set cookie lifetime to 125 minutes at entry. Enforce the earlier idle deadline server-side. No redirect means no recovery row.
  Late tabs and lost replies use GET exit only. Remove private data and disallow receipts after end.
  Share is_return_url validation. HTTPS or dev loopback HTTP, ≤470 characters. Never fetch.
  Replace all encoded event spellings and for send/save replace envelopeId with target. Preserve other query and fragment.
- [ ] Run R first_exit and V exit. `?%65vent=x&a=1#f` retains a=1 and #f with one event=save and one target ID.
  Cancel adds no ID. Unknown visitors stay local.

### Task 23 — Wire four public operations behind the release gate (770 lines)

**Files** Change api/operations.yaml, A/{routes,model,names,fields,views}.rs, A/console/{settings,visit}.rs.
Regenerate api/esignature.yaml and A/contract_names.rs. Test R view_contract.

**Interfaces** Consume Caller and issue. Under /restapi/v2.1/accounts/{accountId} POST the following.
Produce `async fn issue_view(state: &ApiState, caller: &Caller, input: TicketInput) -> Result<ViewUrl, ApiError>`.
No browser wrapper.

| Path | operationId | State |
|---|---|---|
| /envelopes/{envelopeId}/views/sender | Views_PostEnvelopeSenderView | created |
| /envelopes/{envelopeId}/views/edit | Views_PostEnvelopeEditView | created including send |
| /envelopes/{envelopeId}/views/correct | Views_PostEnvelopeCorrectView | sent or delivered |
| /views/console | Views_PostAccountConsoleView | account, optional visible target |

- [ ] view_contract checks each operation with mixed case, duplicate names, unknown fields and disabled client.
  Expect 201 application/json with only {"url":"https://example.org/console/open/opaque-ticket"} using configured origin.
- [ ] Accept direct {"returnUrl":"https://app.example/finish","viewAccess":"envelope","settings":{"startingScreen":"Tagger"}}.
  Require both strings. Reject legacy correct and SDK wrappers. Console accepts absent body, {} or optional envelopeId and returnUrl strings.
  Check visibility and state before issue. Keep recipient operation independent.
- [ ] Map bad credentials to 401, invisible or missing to 404, wrong state to 400 ENVELOPE_INVALID_STATUS,
  malformed to 400 INVALID_REQUEST_BODY and invalid values to 400 INVALID_REQUEST_PARAMETER.
  Use MIT schema revision 858a3ae59b0edbc8beea4fa3a6d7fe803833dd68 per api/README.md.
- [ ] Run `make api api-check` and R view_contract. Verify operation names and response shape. Enable only in integration harness until Task 24.

### Task 24 — Open safely in the browser (870 lines)


**Files** Create U/Banner.vue, C/playwright.config.ts, C/e2e/fixture.ts. Change Server/{server,config}.rs, A/config.rs,
A/console/{mod,assets,visit,exit}.rs, U/{App.vue,Review.vue,visit.ts,api.ts}. Test R frame_policy, P frames.

**Interfaces** GET /console/visit/{id}/ public shell. Session gains visit?:VisitInfo,
VisitInfo{kind,issuer,application,accountId,accountName,targetId?,start,canReturn:boolean,idleAt,endsAt}.
Produce `function openVisit(session: Session): Promise<void>`. Add console.frame_ancestors array of exact HTTPS origins default [].

- [ ] frame_policy rejects wildcard and inferred callback origins. frames opens across sites with blocked cookies.
  Expect fresh-link and top-level instructions, no retry. With cookies expect banner before upload and in review dialog.
- [ ] Allow framing only for envelope visits by listed origins. Use SameSite=None and Partitioned there following S/session.rs.
  Keep account and login top-level. Probe session from public shell. Keep fixed server identity and account ID,
  issuer, app and scope visible even in narrow dialogs. No confirmation click. Warn before idle expiry.
- [ ] Wire actual steps, Back, Continue, Cancel, Save and leave and discard. Honor stored start despite send=0 or send=1.
  Account opens list, draft editor or documents. With callback return unchanged on leaving starting draft.
  List and document starts require explicit Return to application. Without URL omit exit and show local status after send.
  Navigate current context only. Clear on revocation. No parent messages. Enable four guarded routes together.
- [ ] Run R frame_policy and P frames on local HTTPS origins. Test all events, two tabs, missing URL and no private data after finish.

### Task 25 — Measure production traffic and memory (660 lines)

**Files** Create C/e2e/{budget.mjs,budget.test.mjs}, .github/workflows/console.yml. Change U/pages.ts, C/package.json, .github/workflows/plan-branch.yml. Test budget.test.mjs and production budget.

**Interfaces** Consume pages and image. Produce `function retainedImages(): number` in pages.ts and
`async function measure(page, fixture)` in budget.mjs returning {encoded,rawJson,calls,pngBytes,requests,pixels,peak,retained,saves} numeric counts.

- [ ] cancelled_bytes injects 100 finished and 40 cancelled body bytes. Expect 140. Duplicate asset names count once only for shipped total.
- [ ] Run cold gzip production at 1280×800 CSS, device scale 1. Sum encoded network response bodies including cancellations.
  Bound HTML, JS and CSS to 160 KiB through list and 320 KiB through editing. Bound all console assets to 1 MiB.
  Keep signer budgets separate. List50 uses 50 drafts, one signer each, numbered 40-character subjects,
  24-character names and distinct change times. Session through list ≤2 data requests and ≤96 KiB raw JSON.
- [ ] Pages500 uses 500 blank 612×792 point pages. Open 250 fit width, jump 400 then 250.
  For each allow ≤100 records per window, ≤3 PNG requests, ≤1 MiB PNG bytes and ≤10 million planned pixels.
  Assert ≤2 in flight and ≤3 retained including stale replies. Tall1 at 200×6000 downshifts or explains refusal.
  No base64 list. Count zero saves during movement and one per completed change.
- [ ] Run `cd apps/console && node --test e2e/budget.test.mjs && npm run budget`.
  Publish counts by fixture. Use independent cached build and browser shards. No time score.

### Task 26 — Prove the journey and accessibility (810 lines)

**Files** Create C/e2e/{journey,accessibility,returns}.spec.ts, U/style.css.
Change C/e2e/fixture.ts, U/{main.ts,App.vue,strings.ts,FieldList.vue,Progress.vue}, .github/workflows/console.yml.
Test P journey, P accessibility, P returns, V catalogue, R hostile_text.

**Interfaces** Consume session, snapshot, confirm and exit. Produce `function message(key: string, locale: string, count?: number): string`
and `async function journey(page: Page, mode: "touch" | "keyboard"): Promise<void>` in fixture.ts. No new routes.

- [ ] journey starts with TOTP, uploads PDF, adds two people, places fields, saves, reloads and sends.
  Use local test mail and real signer. Finish, follow progress and compare downloaded completed PDF and certificate with evidence.
  Repeat on desktop, touch and keyboard only. Exercise offline failure, switch, logout and revoked access.
- [ ] accessibility runs axe at 320 CSS pixels, 400% zoom and narrow frame. Expect no violations or page-wide horizontal scroll.
  Put labelled summaries in place of rows and properties below page. Keep focus above keyboard and sticky actions.
  Test long RTL catalogue, fallback, plurals and unchanged x=10. Record manual screen reader, focus, contrast and touch results.
- [ ] returns exercises send, save, cancel, error, sessionEnd and revocation with independent embedding origin,
  blocked cookies, absent callback, duplicate finish and both sides of recovery deadline. Check banner inside dialogs.
  hostile_text uses markup, bidi override, slash and CRLF. Expect literal text, visible controls, safe attachment and clean logs.
- [ ] Run P journey, P accessibility, P returns, V catalogue and R hostile_text.
  Wait on named states and captured requests. Use controlled clocks for deadlines. No speed threshold.

### Task 27 — Exercise pinned examples and record outcomes (840 lines)

**Files** Create tests/conformance/lib/console.test.mjs, docs/compat/console-results.md.
Change tests/conformance/{lib/scenarios.mjs,lib/driver.mjs,node/driver.js,python/driver.py,java/driver/Driver.java,csharp/Driver/Driver.cs},
.github/workflows/{conformance,console}.yml, docs/compat/{matrix,decisions}.md and CHANGELOG.md. Test console.test.mjs and both database wrappers.

**Interfaces** Consume tests/conformance/pins.toml, public POSTs and existing driver protocol.
Produce `async function checkConsoleView(url, expectedStart, expectedScope)` in scenarios.mjs returning trial result
{start,scope,anchorCount,restricted} with string start and scope, numeric count and boolean restricted. No server changes.

- [ ] example_entry asserts stored Prepare with send=0 and send=1 and stored Tagger with either hint.
  Verify conversion, at least one resolved anchor and refused restricted changes. Keep ticket URLs out of reports.
- [ ] Exercise unchanged MIT eg011 for Node, Python, Java and C# at both entry steps.
  Cover C# query replacement. Exercise eg012 list, draft and sent where supported.
  Verify actual state separately through REST. Record edit and correct as own contract cases only.
- [ ] Run `node --test tests/conformance/lib/console.test.mjs`. On GitHub or with director run
  `cargo test -p signxline-api --test console sqlite::` and `cargo test -p signxline-api --test console postgres::`
  with SIGNXLINE_TEST_PG_URL set. Fail CI setup if absent. Run conformance by language and browser by journey on GitHub.
  Record revision, commands, run links, counts, failures, skips and manual observations. Never infer a pass.
- [ ] Record D-0230–0239 and each public difference including previousPage, account-wide scope and return extensions.
  Document dedicated least-privilege sender, trusted framing origins, exclusive OAuth origin, scanner consumption,
  callback authentication and REST verification. Add Unreleased entry. Review one complete PR against all rows below.

## Requirement coverage

| Requirement | Tasks |
|---|---|
| R01 Independent release assets and budgets | 1–2, 15, 25 |
| R02 Login, accounts and revocation | 1, 3–4, 26 |
| R03 Browse, bin and restore | 5–6, 19 |
| R04 Upload, preparation and replacement | 10–12, 15 |
| R05 Draft data survives reopen | 7–10, 13 |
| R06 Conflicts and replay | 7–9, 17b–19, 22 |
| R07 Rotated placement | 15, 16a, 26 |
| R08 Single-field editing | 12–13, 16a–16b |
| R09 Preserve derived fields | 11–13, 15–16b |
| R10 Notices, workflow and freeze | 7, 11–14, 17b, 20 |
| R11 Delivery, review and schedule | 6, 14, 17a–17b |
| R12 Actions and evidence | 6, 18–19, 26 |
| R13 View creation and settings | 20–24, 27 |
| R14 Visits and returns | 20–24, 26 |
| R15 Accessible journey | 5, 15–16b, 24, 26 |
| R16 Protection, text, zones and audit | 1–4, 6–8, 10, 14, 20–26 |
| R17 Recorded cross-platform results | 25–27 |
