#!/usr/bin/env bash
# Says what is known about a failed fuzz run, from its log. The log can quote the input,
# which nobody is to see (.github/workflows/fuzz.yml). So this prints only words of its own
# and places in files of this repository.
# Usage: fuzz-report.sh LOG
set -euo pipefail
log=$1
root=$(cd "$(dirname "$0")/.." && pwd -P)

# Reads places such as /somewhere/src/a.rs:12:3 and prints those in this repository.
own() {
	while IFS=: read -r file line _; do
		file=${file#"$root"/}
		[[ $file =~ ^crates/[a-z0-9_/-]+\.rs$ && $line =~ ^[0-9]{1,6}$ ]] || continue
		[ -f "$root/$file" ] && echo "$file:$line"
	done
	return 0
}

kinds=(
	stack-overflow heap-buffer-overflow stack-buffer-overflow global-buffer-overflow
	heap-use-after-free double-free allocation-size-too-big SEGV ABRT FPE ILL BUS
	'deadly signal' 'fuzz target exited' out-of-memory timeout 'detected memory leaks'
)
reason=
for kind in "${kinds[@]}"; do
	if grep -aqE "^==[0-9]+== ?ERROR: (AddressSanitizer|LeakSanitizer|libFuzzer): $kind( |\$)" "$log"; then
		reason=$kind
		break
	fi
done
echo "Reason: ${reason:-unknown}"

# Rust writes the message on the next line.
panics=$(grep -aoE "^thread '[^']*' (\([0-9]+\) )?panicked at [^ :]+:[0-9]+:[0-9]+:$" "$log" | sed 's/.* panicked at //' || true)
if [ -n "$panics" ]; then
	place=$(own <<<"$panics" | head -n 1)
	echo "Panic: ${place:-in a library}"
fi

# The first is where it happened, the last is the fuzz target.
frames=$(grep -aE '^ +#[0-9]+ 0x[0-9a-f]+ in ' "$log" | grep -aoE '/[^ :]+\.rs:[0-9]+' || true)
own <<<"$frames" | awk '!seen[$0]++' | head -n 5 | sed 's/^/Called from: /'
