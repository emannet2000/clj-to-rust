#!/usr/bin/env python3
"""Generate the embedded runtime string and the runtime-function table."""
import pathlib
import re
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
runtime = subprocess.check_output([sys.argv[1], "--runtime-source"], text=True)


def escape(s: str) -> str:
    out = []
    for ch in s:
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\t":
            out.append("\\t")
        elif ch == "\r":
            out.append("\\r")
        else:
            out.append(ch)
    return "".join(out)


(HERE / "runtime_text.clj").write_text(
    '(def runtime-source "' + escape(runtime) + '")\n'
)

names = sorted(
    set(
        re.findall(
            r"^pub fn ((?:c_|str_|math_|spec_|gen_|stest_|async_)[A-Za-z0-9_]+)", runtime, re.MULTILINE
        )
    )
)
body = " ".join('"%s"' % n for n in names)
(HERE / "rt_fns.clj").write_text("(def rt-fns #{" + body + "})\n")
print("wrote runtime_text.clj (%d bytes) and rt_fns.clj (%d names)" % (len(runtime), len(names)))
