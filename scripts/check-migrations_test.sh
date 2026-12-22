#!/usr/bin/env bash
# Tests for scripts/check-migrations.sh. Builds throwaway repositories and
# runs the check against one branch per case.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/check-migrations.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mig=crates/signxline-store/migrations
fails=0

# new_repo <dir> [files in the base commit...]
new_repo() {
	local dir=$1
	shift
	mkdir -p "$dir"
	cd "$dir"
	git init -q -b main .
	git config user.email t@example.invalid
	git config user.name t
	git config commit.gpgsign false
	echo base > README.md
	for f in "$@"; do
		mkdir -p "$(dirname "$f")"
		echo "-- base" > "$f"
	done
	git add -A && git commit -qm base
}

# run_case <name> <base-ref> <want-exit> <must-contain> <must-not-contain> -- <changes...>
# A change is a path to add, "~path" to edit a file, "-path" to delete one,
# "*path" to make one executable, "@path" to turn one into a symlink, or
# "old>new" to rename one.
run_case() {
	local name=$1 base=$2 want=$3 has=$4 hasnt=$5
	shift 6
	git checkout -q -b "$name" main
	for f in "$@"; do
		case $f in
		-*) git rm -q -- "${f#-}" ;;
		"~"*) echo "-- edited" >> "${f#\~}" ;;
		"*"*) chmod +x "${f#\*}" ;;
		"@"*) rm "${f#@}" && ln -s ../README.md "${f#@}" ;;
		*">"*) git mv -- "${f%%>*}" "${f#*>}" ;;
		*)
			mkdir -p "$(dirname "$f")"
			echo "-- $name" > "$f"
			;;
		esac
	done
	git add -A && git commit -qm "$name"
	expect "$name" "$base" "$want" "$has" "$hasnt"
}

# expect <branch> <base-ref> <want-exit> <must-contain> <must-not-contain> [<merged-ref>]
# (a <must-contain> that starts with "=" is a whole line):
# runs the check of <branch> against <base-ref>, then returns to main.
expect() {
	local name=$1 base=$2 want=$3 has=$4 hasnt=$5
	local out got=0
	out=$("$script" "$base" "$name" ${6:+"$6"} 2>&1) || got=$?
	git checkout -q main
	if [ "$got" -ne "$want" ]; then
		echo "FAIL $name (exit $got, want $want)"; echo "$out" | sed 's/^/  | /'; fails=$((fails + 1)); return
	fi
	# A <must-contain> that starts with "=" must match a whole line.
	if [[ $has == =* ]] && ! grep -qxF -- "${has#=}" <<<"$out"; then
		echo "FAIL $name (no line is ${has#=})"; echo "$out" | sed 's/^/  | /'; fails=$((fails + 1)); return
	fi
	if [ -n "$has" ] && [[ $has != =* ]] && ! grep -qF -- "$has" <<<"$out"; then
		echo "FAIL $name (output lacks $has)"; echo "$out" | sed 's/^/  | /'; fails=$((fails + 1)); return
	fi
	if [ -n "$hasnt" ] && grep -qF -- "$hasnt" <<<"$out"; then
		echo "FAIL $name (output names $hasnt)"; echo "$out" | sed 's/^/  | /'; fails=$((fails + 1)); return
	fi
	echo "ok $name"
}

# A repository whose main already has migration 0002 in both driver folders.
new_repo "$tmp/with" "$mig/sqlite/0001_foundation.sql" "$mig/postgres/0001_foundation.sql" \
	"$mig/sqlite/0002_jobs.sql" "$mig/postgres/0002_jobs.sql"

run_case no-migration main 0 "0 new migration(s)" "" -- docs/x.md
run_case next-number main 0 "2 new migration(s)" "" -- "$mig/sqlite/0003_a.sql" "$mig/postgres/0003_a.sql"
run_case stale-number main 1 "0002_b.sql" "" -- "$mig/sqlite/0002_b.sql"
run_case one-stale-of-two main 1 "0001_c.sql" "0003_d.sql" -- "$mig/sqlite/0001_c.sql" "$mig/sqlite/0003_d.sql"
# Each driver folder is compared with its own latest.
run_case stale-postgres-only main 1 "postgres/0002_e.sql" "sqlite/0003_e.sql" -- "$mig/sqlite/0003_e.sql" "$mig/postgres/0002_e.sql"
# A merged migration may not be edited or deleted.
run_case edited main 1 "sqlite/0001_foundation.sql was changed" "postgres/0001" -- "~$mig/sqlite/0001_foundation.sql"
run_case deleted main 1 "postgres/0002_jobs.sql was deleted" "sqlite/0002_jobs.sql was" -- "-$mig/postgres/0002_jobs.sql"
# Two migrations with one number, added after the base was checked.
run_case same-number main 1 "share the number 0003" "0003_f.sql is numbered" -- "$mig/sqlite/0003_f.sql" "$mig/sqlite/0003_g.sql" "$mig/postgres/0003_f.sql"
run_case gap main 1 "migration 0003 is missing from $mig/sqlite" "" -- "$mig/sqlite/0004_h.sql" "$mig/postgres/0004_h.sql"
# One error per gap, as a range when it spans several numbers.
run_case big-gap main 1 "migrations 0003 to 9998 are missing from $mig/sqlite" "migration 0003 is missing" -- "$mig/sqlite/9999_big.sql" "$mig/postgres/9999_big.sql"
expect big-gap main 1 "migrations 0003 to 9998 are missing from $mig/postgres" "migration 9998 is missing"
expect big-gap main 1 "=2 migration problem(s); 2 new migration(s). See CONTRIBUTING.md, \"Migration numbers\"." ""
run_case two-gaps main 1 "migration 0003 is missing from $mig/postgres" "migration 0005 is missing" -- "$mig/sqlite/0004_x.sql" "$mig/postgres/0004_x.sql" "$mig/sqlite/0007_x.sql" "$mig/postgres/0007_x.sql"
expect two-gaps main 1 "migrations 0005 to 0006 are missing from $mig/sqlite" "migration 0006 is missing"
expect two-gaps main 1 "=4 migration problem(s); 4 new migration(s). See CONTRIBUTING.md, \"Migration numbers\"." ""
run_case bad-name main 1 "sqlite/0003-i.sql is not a migration file name" "" -- "$mig/sqlite/0003-i.sql"
run_case upper-name main 1 "postgres/0003_J.sql is not a migration file name" "" -- "$mig/sqlite/0003_j.sql" "$mig/postgres/0003_J.sql"
run_case not-sql main 1 "sqlite/notes.md is not a migration file name" "" -- "$mig/sqlite/notes.md"
run_case nested main 1 "sqlite/old/0003_k.sql is not a migration file name" "" -- "$mig/sqlite/old/0003_k.sql"
run_case one-folder main 1 "migration 0003 is in $mig/sqlite but not in $mig/postgres" "" -- "$mig/sqlite/0003_l.sql"
run_case other-folder main 1 "migration 0003 is in $mig/postgres but not in $mig/sqlite" "" -- "$mig/postgres/0003_m.sql"
run_case different-numbers main 1 "migration 0004 is in $mig/postgres but not in $mig/sqlite" "" -- "$mig/sqlite/0003_n.sql" "$mig/postgres/0003_n.sql" "$mig/postgres/0004_n.sql" "$mig/sqlite/0005_n.sql"
# Only sqlite/ and postgres/ may hold anything: a misspelled folder never runs.
run_case misspelled-folder main 1 "postgresql/0003_t.sql is outside the driver folders" "postgres/0001" -- "$mig/sqlite/0003_t.sql" "$mig/postgres/0003_t.sql" "$mig/postgresql/0003_t.sql"
# A misspelled folder that is a symlink to a driver folder runs nothing either.
git checkout -q -b symlinked-folder main
ln -s postgres "$mig/postgresql"
git add -A && git commit -qm symlinked-folder
expect symlinked-folder main 1 "$mig/postgresql is outside the driver folders" "postgres/0001"
expect symlinked-folder main 1 "=1 migration problem(s); 0 new migration(s). See CONTRIBUTING.md, \"Migration numbers\"." ""
# The migrations folder itself as a symlink or submodule fails up front, by
# name, not as deleted migrations.
git checkout -q -b folder-symlink main
git mv "$mig" db-migrations
ln -s ../../db-migrations "$mig"
git add -A && git commit -qm folder-symlink
expect folder-symlink main 1 "$mig must be a real directory on folder-symlink, but it is a symlink (120000)" "was deleted"
expect folder-symlink main 1 "=1 migration problem(s); 0 new migration(s). See CONTRIBUTING.md, \"Migration numbers\"." ""
git checkout -q -b folder-submodule main
git rm -rq "$mig"
git update-index --add --cacheinfo 160000,"$(git rev-parse main)","$mig"
git commit -qm folder-submodule
expect folder-submodule main 1 "$mig must be a real directory on folder-submodule, but it is a submodule (160000)" "was deleted"
expect folder-submodule main 1 "=1 migration problem(s); 0 new migration(s). See CONTRIBUTING.md, \"Migration numbers\"." ""
# The same for a folder above it.
git checkout -q -b parent-symlink main
git mv crates/signxline-store store-real
mkdir -p crates
ln -s ../store-real crates/signxline-store
git add -A && git commit -qm parent-symlink
expect parent-symlink main 1 "crates/signxline-store must be a real directory on parent-symlink, but it is a symlink (120000)" "was deleted"
expect parent-symlink main 1 "=1 migration problem(s); 0 new migration(s). See CONTRIBUTING.md, \"Migration numbers\"." ""
# A file where the folder should be.
git checkout -q -b folder-file main
git rm -rq "$mig"
mkdir -p "$(dirname "$mig")"
echo "-- not a folder" > "$mig"
git add -A && git commit -qm folder-file
expect folder-file main 1 "$mig must be a real directory on folder-file, but it is a file (100644)" "was deleted"
run_case top-level-file main 1 "$mig/0003_u.sql is outside the driver folders" "" -- "$mig/0003_u.sql"
# A name with "," "::" or "%" cannot change the annotation: escaped in the
# file property (%2C %3A %25), and in the message only "%".
run_case comma-name main 1 "=::error file=$mig/a%2Cb.sql::$mig/a,b.sql is outside the driver folders; a migration goes in $mig/sqlite/ and $mig/postgres/, and nothing else goes under $mig/" "file=$mig/a," -- "$mig/a,b.sql"
run_case colons-name main 1 "=::error file=$mig/a%3A%3Ab.sql::$mig/a::b.sql is outside the driver folders; a migration goes in $mig/sqlite/ and $mig/postgres/, and nothing else goes under $mig/" "file=$mig/a:" -- "$mig/a::b.sql"
run_case percent-name main 1 "=::error file=$mig/50%25.sql::$mig/50%25.sql is outside the driver folders; a migration goes in $mig/sqlite/ and $mig/postgres/, and nothing else goes under $mig/" "50%.sql" -- "$mig/50%.sql"
# A name git quotes is reported as such, not as outside the driver folders.
run_case quoted-name main 1 "holds a character outside" "is outside the driver folders" -- "$mig/sqlite/0003_é.sql" "$mig/postgres/0003_e.sql"
run_case renamed main 1 "sqlite/0002_jobs.sql was deleted" "" -- "$mig/sqlite/0002_jobs.sql>$mig/sqlite/0002_queue.sql"
run_case mode-change main 1 "sqlite/0001_foundation.sql was changed" "" -- "*$mig/sqlite/0001_foundation.sql"
run_case to-symlink main 1 "postgres/0002_jobs.sql was changed" "" -- "@$mig/postgres/0002_jobs.sql"
# A new migration that is a symlink: its target could change unseen.
git checkout -q -b new-symlink main
ln -s ../../../../README.md "$mig/sqlite/0003_o.sql"
echo "-- new-symlink" > "$mig/postgres/0003_o.sql"
git add -A && git commit -qm new-symlink
expect new-symlink main 1 "sqlite/0003_o.sql is not a regular file (120000)" ""
# A branch cut before main gained a migration is not blamed for it.
git checkout -q -b behind main
echo behind > docs-behind.md
git add -A && git commit -qm behind
git checkout -q main
echo "-- later" > "$mig/sqlite/0003_p.sql"
echo "-- later" > "$mig/postgres/0003_p.sql"
git add -A && git commit -qm later
expect behind main 0 "0 new migration(s)" "::error"
# A branch cut before main gained 0003 adds its own 0003 in both folders:
# only the stale check sees it.
git checkout -q -b stale-behind behind
echo "-- stale-behind" > "$mig/sqlite/0003_q.sql"
echo "-- stale-behind" > "$mig/postgres/0003_q.sql"
git add -A && git commit -qm stale-behind
expect stale-behind main 1 "0003_q.sql is numbered at or below the base branch latest (0003)" "share the number"
expect stale-behind main 1 "2 migration problem(s)" "share the number"
# Unrelated histories have no point to count the branch's changes from.
git checkout -q --orphan unrelated
git rm -rqf . && echo x > x.md && git add x.md && git commit -qm unrelated
expect unrelated main 2 "share no history" ""
# A pull request stacked on another (base "lower", not main) may change a
# migration that only "lower" has: checked against main as <merged> it passes,
# and an edit of one main has is still caught.
git checkout -q -b lower main
echo "-- lower" > "$mig/sqlite/0004_r.sql"
echo "-- lower" > "$mig/postgres/0004_r.sql"
git add -A && git commit -qm lower
git checkout -q -b upper lower
echo "-- fixed" >> "$mig/sqlite/0004_r.sql"
git add -A && git commit -qm upper
git checkout -q -b upper-edits-main upper
echo "-- edited" >> "$mig/postgres/0001_foundation.sql"
git add -A && git commit -qm upper-edits-main
expect upper lower 0 "0 new migration(s)" "::error" main
expect upper lower 1 "sqlite/0004_r.sql was changed" "" lower
expect upper-edits-main lower 1 "postgres/0001_foundation.sql was changed" "sqlite/0004_r.sql" main
expect upper lower 2 "nosuchmerged" "" nosuchmerged
# A stacked branch whose base "lower" was squash-merged into main, then
# retargeted to main: its fork point is still the old main, so only the
# comparison with main itself sees it change lower's migration.
git checkout -q -b squash-lower main
echo "-- squash-lower" > "$mig/sqlite/0004_v.sql"
echo "-- squash-lower" > "$mig/postgres/0004_v.sql"
git add -A && git commit -qm squash-lower
git checkout -q -b squash-upper squash-lower
echo "-- fixed" >> "$mig/sqlite/0004_v.sql"
git add -A && git commit -qm squash-upper
git checkout -q -b squash-upper-adds squash-lower
echo "-- adds" > "$mig/sqlite/0005_w.sql"
echo "-- adds" > "$mig/postgres/0005_w.sql"
git add -A && git commit -qm squash-upper-adds
git checkout -q -b squash-main main
git checkout -q squash-lower -- "$mig"
git commit -qm "squash of squash-lower"
expect squash-upper squash-main 1 "sqlite/0004_v.sql differs from squash-main" "postgres/0004_v.sql" squash-main
expect squash-upper squash-main 1 "1 migration problem(s)" "" squash-main
expect squash-upper-adds squash-main 0 "2 new migration(s)" "::error" squash-main
# Still stacked on squash-lower when it was squash-merged: caught before the
# retarget too, which is how CI runs it (base lower, merged main).
expect squash-upper squash-lower 1 "sqlite/0004_v.sql differs from squash-main" "" squash-main
# On purpose: a branch cut before its base got a later fix holds the older
# copy, though it never edited it; it must be brought up to date first.
git checkout -q -b squash-lower-fixed squash-lower
echo "-- later fix" >> "$mig/postgres/0004_v.sql"
git add -A && git commit -qm squash-lower-fixed
git checkout -q -b squash-stale squash-lower
echo stale > docs-stale.md
git add -A && git commit -qm squash-stale
git checkout -q -b squash-main-fixed main
git checkout -q squash-lower-fixed -- "$mig"
git commit -qm "squash of squash-lower-fixed"
expect squash-stale squash-main-fixed 1 "postgres/0004_v.sql differs from squash-main-fixed; bring the branch up to date with squash-main-fixed" "sqlite/0004_v.sql" squash-main-fixed
# Changed since the fork point and at <merged>: reported once.
expect upper-edits-main lower 1 "1 migration problem(s)" "differs from" main
# A base that was never fetched must be an error, not "ok".
run_case missing-ref nosuchref 2 "nosuchref" "" -- docs/y.md

# Run from a subdirectory: the answer must not depend on the current directory.
git checkout -q -b from-subdir main
echo "-- from-subdir" > "$mig/sqlite/0002_s.sql"
git add -A && git commit -qm from-subdir
got=0
out=$(cd "$mig" && "$script" main from-subdir 2>&1) || got=$?
git checkout -q main
if [ "$got" -eq 1 ] && grep -qF -- "0002_s.sql" <<<"$out"; then
	echo "ok from-subdir"
else
	echo "FAIL from-subdir (exit $got, want 1)"; echo "$out" | sed 's/^/  | /'; fails=$((fails + 1))
fi

# A repository with no migrations folder yet (signxline before Plan 1.1 Task 3).
new_repo "$tmp/without"
run_case no-folders main 0 "0 new migration(s)" "" -- docs/z.md
run_case first-migration main 0 "2 new migration(s)" "" -- "$mig/sqlite/0001_foundation.sql" "$mig/postgres/0001_foundation.sql"
# A gap at the start of the numbering, a single number and a range.
run_case gap-at-one main 1 "migration 0001 is missing from $mig/sqlite" "" -- "$mig/sqlite/0002_a.sql" "$mig/postgres/0002_a.sql"
run_case range-at-one main 1 "migrations 0001 to 0002 are missing from $mig/postgres" "" -- "$mig/sqlite/0003_a.sql" "$mig/postgres/0003_a.sql"
expect range-at-one main 1 "=2 migration problem(s); 2 new migration(s). See CONTRIBUTING.md, \"Migration numbers\"." ""

if [ "$fails" -gt 0 ]; then
	echo "$fails case(s) failed"
	exit 1
fi
echo "all cases passed"
