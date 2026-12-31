#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd .. && pwd -P)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
check() {
	cat >"$tmp/log"
	bash fuzz-report.sh "$tmp/log" >"$tmp/found"
	printf '%s\n' "$@" | diff - "$tmp/found" || { echo "not as expected"; exit 1; }
}
own=$root/crates/signxline-pdf/src

# The place of a panic, and nothing of its message.
check 'Reason: deadly signal' 'Panic: crates/signxline-pdf/src/text.rs:12' \
	'Called from: crates/signxline-pdf/src/text.rs:12' \
	'Called from: crates/signxline-pdf/src/document.rs:7' <<END
INFO: Seed: 1
thread '<unnamed>' (77) panicked at $own/text.rs:12:3:
SECRET is not a number
==9== ERROR: libFuzzer: deadly signal
    #0 0x55 in __sanitizer_print_stack_trace (/x/read+0x1) (BuildId: 7)
    #1 0x56 in one<SECRET> $own/text.rs:12:3
    #2 0x57 in one $own/text.rs:12:3
    #3 0x58 in two $own/document.rs:7:9
Base64: U0VDUkVU
END

# A library, and a stack that is full.
check 'Reason: stack-overflow' <<END
==9==ERROR: AddressSanitizer: stack-overflow on address 0x7ffc (pc 0x55)
    #0 0x55 in deep /home/me/.cargo/registry/src/index/other-1.0.0/src/lib.rs:5:1
END
check 'Reason: unknown' 'Panic: in a library' <<END
thread 'main' panicked at /home/me/.cargo/registry/src/index/other-1.0.0/src/lib.rs:5:1:
END

# What an input could write into a message.
check 'Reason: unknown' <<END
said: ==9== ERROR: libFuzzer: timeout after
==9== ERROR: libFuzzer: SECRET
    #0 0x55 in one $own/SECRET.rs:12:3
    #1 0x55 in one $root/crates/../SECRET/text.rs:12:3
thread 'x' panicked at SECRET
END
echo "fuzz-report: ok"
