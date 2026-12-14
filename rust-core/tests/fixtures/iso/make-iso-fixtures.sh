#!/bin/bash
# 重新生成本目录里由真实工具造的 iso 夹具（只在 macOS 上跑：用到 bsdtar 与 hdiutil）。
#   rr.iso          bsdtar，只带 Rock Ridge（SL 符号链接、PX 权限）
#   rr-joliet.iso   bsdtar，Rock Ridge + Joliet
#   hdi-joliet.iso  hdiutil，Joliet + 没有 NM 的 Rock Ridge（符号链接的目标在文件内容里）
# 三个镜像解出来的文件逐字节相同（sha256 见 containertests 的 iso 用例）。
# multi.iso 是手拼的（archive/isofixture.rs，多区段文件），由 containertests::write_iso_samples 写出。
# 造完裁掉末尾的填充块并把卷空间大小改成裁剪后的块数（原始镜像 400–900KB，裁后 80–100KB）。
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/zpack-iso-fixtures.XXXXXX")"
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p "src/long directory name with spaces/nested" "src/资料 目录"
python3 - <<'PY'
import random
base = "src/"
open(base + "hello world.txt", "wb").write(b"hello iso world line 0123456789\n" * 160)
open(base + "empty.bin", "wb").write(b"")
open(base + "中文 文件名.txt", "wb").write("iso 夹具：中文与空格路径\n".encode() * 2)
open(base + "资料 目录/载荷 文件.txt", "wb").write("wim 夹具载荷：中文与空格路径".encode())
open(base + "long directory name with spaces/nested/deep file with a very long name indeed.bin",
     "wb").write(random.Random(11).randbytes(5000))
PY
ln -s "hello world.txt" "src/link to hello.txt"
bsdtar -cf rr.iso --format iso9660 --options iso9660:!joliet src
bsdtar -cf rr-joliet.iso --format iso9660 --options iso9660:joliet src
hdiutil makehybrid -iso -joliet -quiet -o hdi-joliet.iso src

python3 - rr.iso rr-joliet.iso hdi-joliet.iso <<'PY'
# 裁剪：最后一个用到的字节之后都是填充。要留住的范围 = 卷描述符、各目录区（含 Rock Ridge 续接区）、
# 路径表、各文件的数据；空文件的 extent 是工具随手写的（libarchive 写 -16），不当真。
# 末尾多留一个空块、结束描述符不动——libarchive 对这两处挑剔（少了任一样 bsdtar 就列不出东西）。
import struct, sys

SECTOR = 2048

def le16(data, at):
    return struct.unpack_from('<H', data, at)[0]

def le32(data, at):
    return struct.unpack_from('<I', data, at)[0]

def trim(path):
    data = bytearray(open(path, 'rb').read())
    descriptors = []
    for idx in range(64):
        at = 16 * SECTOR + idx * SECTOR
        if data[at + 1:at + 6] != b'CD001':
            break
        descriptors.append((at, data[at]))
        if data[at] == 255:
            break
    primary = next(at for at, kind in descriptors if kind == 1)
    block_bytes = le16(data, primary + 128) or 2048
    ranges = [(16 * SECTOR, (len(descriptors) + 1) * SECTOR)]

    def walk_directory(extent, size, depth=0):
        start = extent * block_bytes
        ranges.append((start, start + size))
        pos = start
        while pos < start + size:
            record_len = data[pos]
            if record_len == 0:  # 块尾的填充：跳到下一块
                pos = (pos // block_bytes + 1) * block_bytes
                continue
            record_extent = le32(data, pos + 2)
            record_size = le32(data, pos + 10)
            flags = data[pos + 25]
            name_len = data[pos + 32]
            name = bytes(data[pos + 33:pos + 33 + name_len])
            system_use = pos + 33 + name_len + (name_len % 2 == 0)
            while system_use + 4 <= pos + record_len:
                signature = bytes(data[system_use:system_use + 2])
                entry_len = data[system_use + 2]
                if entry_len < 4 or system_use + entry_len > pos + record_len:
                    break
                if signature == b'CE' and entry_len >= 28:  # 续接区：三个字段都是双字节序
                    area = le32(data, system_use + 4) * block_bytes + le32(data, system_use + 12)
                    ranges.append((area, area + le32(data, system_use + 20)))
                system_use += entry_len
            if flags & 0x02:
                if name not in (b'\x00', b'\x01') and depth < 64:
                    walk_directory(record_extent, record_size, depth + 1)
            elif record_size:
                ranges.append((record_extent * block_bytes, record_extent * block_bytes + record_size))
            pos += record_len

    for at, kind in descriptors:
        if kind in (1, 2):
            walk_directory(le32(data, at + 158), le32(data, at + 166))
            table_size = le32(data, at + 132)
            for table_at, endian in ((140, '<'), (144, '<'), (148, '>'), (152, '>')):
                table_block = struct.unpack_from(endian + 'I', data, at + table_at)[0]
                if table_block:
                    ranges.append((table_block * block_bytes, table_block * block_bytes + table_size))
    max_end = max(end for _, end in ranges)
    new_size = (max_end + SECTOR - 1) // SECTOR * SECTOR + SECTOR
    blocks = new_size // SECTOR
    for at, kind in descriptors:
        if kind in (1, 2):
            struct.pack_into('<I', data, at + 80, blocks)
            struct.pack_into('>I', data, at + 84, blocks)
    del data[new_size:]
    open(path, 'wb').write(data)

for arg in sys.argv[1:]:
    trim(arg)
PY

for name in rr.iso rr-joliet.iso hdi-joliet.iso; do
	cp "$name" "$here/$name"
	echo "$here/$name  $(stat -f %z "$name") 字节"
done
