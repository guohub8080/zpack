#!/usr/bin/env python3
"""从 golden 帮助文本生成 catalog.rs（命令目录静态表）。

golden 文件由 Go CLI 抓取：`zpack <命令> --help` 的 stdout，存在 tests/golden/help/。
抓取脚本见 tests/golden/README.md。命令的 Use / Short / Long 改动时：重抓 golden → 重跑本脚本 → cargo fmt。

用法：python3 -I rust-core/src/contract/gen_catalog.py
"""
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.abspath(__file__))
GOLDEN_DIR = os.path.join(ROOT, "..", "..", "tests", "golden", "help")
OUTPUT = os.path.join(ROOT, "catalog.rs")


def read_golden(name):
    with open(os.path.join(GOLDEN_DIR, name + ".txt"), encoding="utf-8") as handle:
        return handle.read()


def children_of(text):
    match = re.search(r"^Available Commands:\n((?:  \S.*\n)+)", text, re.M)
    if not match:
        return []
    result = []
    for line in match.group(1).splitlines():
        name = line.strip().split(" ")[0]
        short = line[2 + max(11, len(name)) + 1:]
        result.append((name, short))
    return result


def flag_lines(text):
    match = re.search(r"^Flags:\n((?: +\S.*\n)+)", text, re.M)
    return match.group(1).splitlines() if match else []


def rust_string(text):
    fence = "#"
    while '"' + fence in text:
        fence += "#"
    return 'r' + fence + '"' + text + '"' + fence


def main():
    root = read_golden("root")
    root_short = root.split("\n")[0]
    specs = []

    def walk(path, short):
        name = "_".join(path) or "root"
        text = read_golden(name)
        lines = text.split("\n")
        usage_idx = lines.index("Usage:")
        if lines[usage_idx - 1] != "":
            raise SystemExit("golden 结构变化：" + name)
        description = "\n".join(lines[:usage_idx - 1])
        specs.append({
            "path": " ".join(path),
            "short": short,
            "long": None if description == short else description,
            "usage_line": lines[usage_idx + 1][2:],
            "flags": flag_lines(text),
        })
        for child, child_short in children_of(text):
            walk(path + [child], child_short)

    walk([], root_short)

    out = []
    out.append("//! 命令目录（静态表）：由 gen_catalog.py 从 golden 帮助文本生成，勿手改。\n")
    out.append("//! 一条命令 = 路径 + 简述 + 详述 + Usage 行 + Flags 区的现成排版行。\n\n")
    out.append("/// 命令在帮助文本里需要的全部素材\n")
    out.append("pub struct CommandSpec {\n")
    out.append("    /// 命令路径（\"compress\" / \"completion bash\"）；根命令为空串\n")
    out.append("    pub path: &'static str,\n")
    out.append("    pub short: &'static str,\n")
    out.append("    /// 详述（cobra 的 Long）；None = 只有简述\n")
    out.append("    pub long: Option<&'static str>,\n")
    out.append("    /// Usage 行（含程序名与 \" [flags]\"）\n")
    out.append("    pub usage_line: &'static str,\n")
    out.append("    /// Flags 区的现成排版行（pflag 的对齐规则已固化在这里）\n")
    out.append("    pub flag_lines: &'static [&'static str],\n}\n\n")
    out.append("/// 全部命令，按 cobra 的名称排序\n")
    out.append("pub static COMMANDS: &[CommandSpec] = &[\n")
    for spec in specs:
        out.append("    CommandSpec {\n")
        out.append("        path: %s,\n" % rust_string(spec["path"]))
        out.append("        short: %s,\n" % rust_string(spec["short"]))
        if spec["long"] is None:
            out.append("        long: None,\n")
        else:
            out.append("        long: Some(%s),\n" % rust_string(spec["long"]))
        out.append("        usage_line: %s,\n" % rust_string(spec["usage_line"]))
        flags = ", ".join(rust_string(line) for line in spec["flags"])
        out.append("        flag_lines: &[%s],\n" % flags)
        out.append("    },\n")
    out.append("];\n")
    with open(OUTPUT, "w", encoding="utf-8") as handle:
        handle.write("".join(out))
    print("wrote %s (%d commands)" % (OUTPUT, len(specs)))


if __name__ == "__main__":
    sys.exit(main())
