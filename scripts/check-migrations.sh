#!/usr/bin/env bash
# Usage: scripts/check-migrations.sh <base> <head> [<merged>]
# Checks the database migrations of <head> against <base> (CONTRIBUTING.md,
# "Migration numbers"). The store applies only versions above the highest one
# a database has recorded, and a merged migration has already run on
# databases in use, so this fails on:
# - a migration added in base..head numbered at or below the highest one in
#   the same driver folder at <base> (it would be skipped);
# - a migration that exists where the branch left <merged> and is edited,
#   deleted, renamed or changed in mode or type on the branch. <merged>
#   (default <base>) is the branch whose migrations have run on databases in
#   use, such as origin/main: a pull request stacked on another has that
#   other branch as <base>, and its new migrations may still change;
# - a migration that is at both <merged> and <head> with other content,
#   mode or type (a stacked branch whose base was squash-merged into
#   <merged>);
# - at <head>: a file in a driver folder that is not a regular file or not
#   named NNNN_<name>.sql (<name> in lower case letters, digits and
#   underscores), two migrations with the same number in one folder, a gap
#   in a folder's numbering (it starts at 0001), or a number that is in one
#   of sqlite/ and postgres/ but not the other; any file under
#   crates/signxline-store/migrations/ outside those two folders;
# - first of all, at <head>: that folder, or one above it, that is not a real
#   directory (a symlink, a submodule or a file); the check stops there.
set -euo pipefail
# [a-z] below means lower case ASCII only in the C locale.
export LC_ALL=C

usage='usage: check-migrations.sh <base> <head> [<merged>]'
base=${1:?$usage}
head=${2:?$usage}
merged=${3:-$base}
root=crates/signxline-store/migrations
drivers=(sqlite postgres)

# The pathspecs below are relative to the repository root, so run from there
# whatever directory the script was called from.
cd "$(git rev-parse --show-toplevel)"

for ref in "$base" "$head" "$merged"; do
	if ! git rev-parse --verify --quiet "$ref^{commit}" >/dev/null; then
		echo "::error::$ref is not a commit in this clone; fetch it first (e.g. git fetch upstream)"
		exit 2
	fi
done

# The first check below counts edits and deletions as those of the branch
# itself, from where it left <merged>: a migration that <merged> gained later
# is not the branch's, and one that is only on a stacked <base> has not run
# anywhere yet. The second compares with <merged> itself.
if ! fork=$(git merge-base "$merged" "$head"); then
	echo "::error::$merged and $head share no history; check them against a base they branch from"
	exit 2
fi

# git_lines <git args...>: sets $lines to the command's output, or exits 2 if
# git fails. It runs in this shell, not in a substitution, so that the exit
# stops the script (a loop fed by a failed command would see no lines, and pass).
git_lines() {
	if ! lines=$(git "$@"); then
		echo "::error::git $* failed"
		exit 2
	fi
}

bad=0
added=0
# escape <text> <in a property: 1 or 0>: sets $escaped to <text> as GitHub's
# workflow commands ask, so that a name cannot cut the message short or point
# the annotation at another file: % CR LF always, and : , in a property too.
escape() {
	escaped=${1//'%'/%25}
	escaped=${escaped//$'\r'/%0D}
	escaped=${escaped//$'\n'/%0A}
	if [ "$2" = 1 ]; then
		escaped=${escaped//:/%3A}
		escaped=${escaped//,/%2C}
	fi
}

err() {
	# err <file or empty> <message>
	local msg
	escape "$2" 0
	msg=$escaped
	if [ -n "$1" ]; then
		escape "$1" 1
		printf '::error file=%s::%s\n' "$escaped" "$msg"
	else
		printf '::error::%s\n' "$msg"
	fi
	bad=$((bad + 1))
}

# The last line of a failed check; the tests match it whole.
summary() {
	echo "$bad migration problem(s); $added new migration(s). See CONTRIBUTING.md, \"Migration numbers\"."
}

# Up front: the migrations folder, and each folder above it, must be a real
# directory on <head>. As a symlink or submodule nothing under it is listed,
# so the checks below would see no files, and only the one for deleted merged
# migrations would fail, with a message about files. So this stops the check
# at once. A missing folder is fine (no migrations yet).
part=
IFS=/ read -ra parts <<<"$root"
for p in "${parts[@]}"; do
	part=${part:+$part/}$p
	git_lines ls-tree "$head" -- "$part"
	[ -n "$lines" ] || break
	entry=${lines%%$'\t'*}
	case $entry in
	"040000 tree "*) continue ;;
	"120000 "*) kind="a symlink" ;;
	"160000 "*) kind="a submodule" ;;
	*) kind="a file" ;;
	esac
	err "$part" "$part must be a real directory on $head, but it is $kind (${entry%% *}); commit the migrations as files in $root/sqlite/ and $root/postgres/"
	summary
	exit 1
done

# A merged migration may not change: databases in use have already run it.
declare -A reported # paths already reported as changed or deleted
git_lines diff --no-renames --diff-filter=DMT --name-status "$fork" "$head" -- "$root/sqlite/" "$root/postgres/"
while IFS=$'\t' read -r status path; do
	[ -n "$path" ] || continue
	case $status in
	D) err "$path" "merged migration $path was deleted; restore it, and undo its effect in a new migration instead" ;;
	*) err "$path" "merged migration $path was changed; restore it as it was where the branch left $merged ($fork), and put the change in a new migration instead" ;;
	esac
	reported[$path]=1
done <<<"$lines"

# The same, compared with <merged> itself: a branch stacked on another that
# was then squash-merged still has its fork point before the squash, so the
# check above does not see it change a migration that <merged> now holds.
# This also flags, on purpose, a branch that holds an older copy of a
# migration <merged> has: it must be brought up to date with <merged> first.
git_lines diff --no-renames --diff-filter=MT --name-only "$merged" "$head" -- "$root/sqlite/" "$root/postgres/"
while IFS= read -r path; do
	[ -n "$path" ] || continue
	[ -z "${reported[$path]:-}" ] || continue
	err "$path" "$path differs from $merged; bring the branch up to date with $merged, restore the migration as $merged has it, and put any change in a new migration instead"
done <<<"$lines"

# Only the driver folders hold migrations: a file anywhere else under $root,
# such as a misspelled postgresql/, would never run. core.quotePath is pinned
# so that a byte outside ASCII is quoted whatever the user's git config says.
git_lines -c core.quotePath=true ls-tree -r --name-only "$head" -- "$root/"
while IFS= read -r path; do
	[ -n "$path" ] || continue
	# git quotes a path with a quote, a backslash, a control character or a
	# byte outside ASCII; no migration file name holds one.
	if [[ $path == \"* ]]; then
		err "" "$path under $root/ holds a character outside lower case letters, digits, underscores, dots and slashes; name a migration $root/<driver>/NNNN_<name>.sql"
		continue
	fi
	inside=
	for driver in "${drivers[@]}"; do
		[[ $path == "$root/$driver/"* ]] && inside=1
	done
	[ -n "$inside" ] || err "$path" "$path is outside the driver folders; a migration goes in $root/sqlite/ and $root/postgres/, and nothing else goes under $root/"
done <<<"$lines"

declare -A numbers # driver -> space-separated numbers at <head>
for driver in "${drivers[@]}"; do
	dir=$root/$driver

	latest=0
	git_lines ls-tree -r --name-only "$base" -- "$dir/"
	while IFS= read -r path; do
		name=${path##*/}
		[[ $name =~ ^([0-9]{4})_ ]] || continue
		n=$((10#${BASH_REMATCH[1]}))
		((n > latest)) && latest=$n
	done <<<"$lines"

	git_lines diff --no-renames --diff-filter=A --name-only "$base" "$head" -- "$dir/"
	while IFS= read -r path; do
		[ -n "$path" ] || continue
		name=${path##*/}
		[[ $name =~ ^([0-9]{4})_ ]] || continue
		added=$((added + 1))
		n=$((10#${BASH_REMATCH[1]}))
		if ((n <= latest)); then
			err "$path" "$(printf 'migration %s is numbered at or below the base branch latest (%04d) in %s; renumber it to %04d or higher' \
				"$name" "$latest" "$dir" "$((latest + 1))")"
		fi
	done <<<"$lines"

	# The folder as it is at <head>.
	declare -A seen=()
	max=0
	git_lines ls-tree -r "$head" -- "$dir/"
	while IFS=$'\t' read -r entry path; do
		[ -n "$path" ] || continue
		name=${path##*/}
		# "<mode> <type> <object>": a symlink or submodule could hold SQL whose
		# edits this check never sees.
		if [[ $entry != "100644 blob "* && $entry != "100755 blob "* ]]; then
			err "$path" "$path is not a regular file (${entry%% *}); commit the migration itself, not a link or submodule"
			continue
		fi
		if [ "$path" != "$dir/$name" ] || ! [[ $name =~ ^([0-9]{4})_[a-z0-9_]+\.sql$ ]]; then
			err "$path" "$path is not a migration file name; name it $dir/NNNN_<name>.sql (<name> in lower case letters, digits and underscores) or move it out of $dir"
			continue
		fi
		n=$((10#${BASH_REMATCH[1]}))
		if [ -n "${seen[$n]:-}" ]; then
			err "$path" "$(printf 'migrations %s and %s share the number %04d in %s; give the newer one the next free number' "${seen[$n]}" "$name" "$n" "$dir")"
			continue
		fi
		seen[$n]=$name
		((n > max)) && max=$n
	done <<<"$lines"
	# One error per gap, not per missing number: a 9999_big.sql would
	# otherwise print thousands of lines.
	for ((n = 1; n <= max; n++)); do
		[ -z "${seen[$n]:-}" ] || continue
		first=$n
		while ((n < max)) && [ -z "${seen[$((n + 1))]:-}" ]; do
			n=$((n + 1))
		done
		if ((first == n)); then
			missing=$(printf 'migration %04d is missing' "$n")
		else
			missing=$(printf 'migrations %04d to %04d are missing' "$first" "$n")
		fi
		err "" "$(printf '%s from %s (numbers run from 0001 without gaps); renumber the migrations above the gap, or bring the branch up to date with %s first' "$missing" "$dir" "$base")"
	done
	numbers[$driver]=" ${!seen[*]} "
	unset seen
done

# Each number is in both driver folders.
for driver in "${drivers[@]}"; do
	for other in "${drivers[@]}"; do
		[ "$driver" != "$other" ] || continue
		for n in ${numbers[$driver]}; do
			if [[ ${numbers[$other]} != *" $n "* ]]; then
				err "" "$(printf 'migration %04d is in %s/%s but not in %s/%s; add it to both, with the same number, and bring the branch up to date with %s first if it is behind' "$n" "$root" "$driver" "$root" "$other" "$base")"
			fi
		done
	done
done

if [ "$bad" -gt 0 ]; then
	summary
	exit 1
fi
echo "Migration order ok: $added new migration(s)."
