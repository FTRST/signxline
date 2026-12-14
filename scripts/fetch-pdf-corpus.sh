#!/usr/bin/env bash
# Usage: scripts/fetch-pdf-corpus.sh [--verify]
# Fetches the PDFs of the corpus at pinned commits into
# crates/signxline-pdf/corpus/.cache/<name>. Only the PDFs are downloaded.
# Idempotent: a commit that is already there isn't fetched again.
# With --verify, every fetched file of the manifest must be there with its
# SHA-256, and come from a commit that is pinned here.
set -euo pipefail

verify=no
case "$#:${1-}" in
0:) ;;
1:--verify) verify=yes ;;
*)
	echo "usage: fetch-pdf-corpus.sh [--verify]" >&2
	exit 2
	;;
esac

# A git hook sets these, and then git would work on signxline itself.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_COMMON_DIR
export GIT_TERMINAL_PROMPT=0

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
corpus="$root/crates/signxline-pdf/corpus"
cache="$corpus/.cache"
mkdir -p "$cache"

# "<url> <commit>", as in the manifest.
sources=()

# fetch <name> <url> <commit> <pattern of the files>...
fetch() {
	local name=$1 url=$2 commit=$3
	shift 3
	local dir="$cache/$name"
	# With --git-dir, git never goes on to search the folders above for a
	# repository, which would be signxline.
	local git=(git -C "$dir" --git-dir=.git)

	sources+=("$url $commit")
	if [ ! -d "$dir/.git" ]; then
		git init --quiet "$dir"
	fi
	"${git[@]}" config remote.origin.url "$url"
	"${git[@]}" config core.autocrlf false
	# A link in the repository becomes a small text file.
	"${git[@]}" config core.symlinks false
	if [ "$("${git[@]}" rev-parse --verify --quiet HEAD || true)" = "$commit" ]; then
		echo "$name: already at $commit"
	else
		"${git[@]}" fetch --quiet --depth 1 --filter=blob:none origin "$commit"
	fi
	"${git[@]}" sparse-checkout set --no-cone "$@"
	# Also restores files that were changed or deleted.
	"${git[@]}" checkout --quiet --force --detach "$commit"
	echo "$name: checked out $commit"
}

fetch hayro https://github.com/LaurenzV/hayro \
	99b8172b901b6138314d9f53f9d2d09cc246b74e \
	'/tests/pdfs/custom/*.pdf' '/tests/pdfs/load/*.pdf' \
	'/tests/pdfs/other/*.pdf' '/tests/pdfs/text/*.pdf'
fetch code-examples-csharp https://github.com/docusign/code-examples-csharp \
	523695c846123b74ba4deefbef1715c5022414ff '*.[pP][dD][fF]'
fetch code-examples-java https://github.com/docusign/code-examples-java \
	e9aa39ed167cc743486cf0138a1270b884a0cbc5 '*.[pP][dD][fF]'
fetch code-examples-node https://github.com/docusign/code-examples-node \
	079c5eb22f931932bc4480d14843071d3a3f2d01 '*.[pP][dD][fF]'
fetch code-examples-python https://github.com/docusign/code-examples-python \
	1795aa630c9159c6138f67cdf9a4405a5547aea1 '*.[pP][dD][fF]'

[ "$verify" = yes ] || exit 0

sha256_of() {
	local sum
	if command -v sha256sum >/dev/null; then
		sum="$(sha256sum <"$1")"
	else
		sum="$(shasum -a 256 <"$1")"
	fi
	printf '%s' "${sum%% *}"
}

is_pinned() {
	local source
	for source in "${sources[@]}"; do
		[ "$source" != "$1" ] || return 0
	done
	return 1
}

checked=0
bad=0
report() {
	printf '%s: %s\n' "$1" "$2" >&2
	bad=$((bad + 1))
}

# The last column can lack its line end.
while IFS=$'\t' read -r set path expected source _ || [ -n "${set-}" ]; do
	case "$set" in
	'#'* | set | built | mutated) continue ;;
	esac
	checked=$((checked + 1))
	case "/$path/" in
	*/../* | //*)
		report "$path" "the path leads out of the cache"
		continue
		;;
	esac
	file="$cache/$path"
	if [ ! -f "$file" ] || [ -L "$file" ]; then
		report "$path" "missing"
	elif [ "$(sha256_of "$file")" != "$expected" ]; then
		report "$path" "the SHA-256 is another one"
	elif ! is_pinned "$source"; then
		report "$path" "its source isn't pinned in this script"
	fi
done <"$corpus/manifest.tsv"

if [ "$checked" -eq 0 ]; then
	echo "the manifest has no fetched files" >&2
	exit 1
fi
if [ "$bad" -gt 0 ]; then
	echo "$bad of $checked files are wrong" >&2
	exit 1
fi
echo "$checked files verified"
