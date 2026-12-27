#!/usr/bin/env perl
# 7-Zip 25.01 源码补丁（Windows 进程内直调）：每处替换必须恰好命中一次；已打过（标记已在）则跳过。
# 由 sevenzip_static.sh 调用：perl sevenzip_patch.pl <源码根的 CPP 目录> <ZpackEntry.cpp 源文件>
#
# 补丁清单：
#   ① MainAr.cpp：main 改名 extern "C" zpack_7z_main_impl（入口改由 ZpackEntry.cpp 的 zpack_7z_main 转调）
#   ② MainAr.cpp：去掉 My_SetDefaultDllDirectories()——SetDefaultDllDirectories 是进程级且不可逆的开关，
#      7z 独立 exe 用它防 DLL 抢载，宿主进程的 DLL 搜索顺序不归引擎改
#   ③ Main.cpp：去掉 SetFileApisToOEM()——同为进程级开关（ANSI 文件 API 换代码页），7z 自己全走 W 系列 API
#   ④ Main.cpp：命令行来源改经 ZpackTakeHostCommandLine() 钩子——宿主进程内不读宿主的 GetCommandLineW()
#   ⑤ Console.mak：ZpackEntry.obj 进 CONSOLE_OBJS（与 Main.obj 同一套编译旗标）
# 往 7z 源码里插的注释一律 ASCII：7z 的旗标是 -Wall -WX，中文代码页下 C4819（文件含当前代码页表示不了的字符）直接是错
use strict;
use warnings;

my ($cpp_dir, $entry_source) = @ARGV;
die "用法: perl sevenzip_patch.pl <CPP 目录> <ZpackEntry.cpp>\n" unless $cpp_dir && $entry_source;

sub slurp {
    my ($path) = @_;
    open my $fh, '<:raw', $path or die "$path: $!";
    local $/;
    my $content = <$fh>;
    close $fh;
    $content =~ s/\r\n/\n/g;    # 源码按 LF 匹配（克隆时 autocrlf 可能写出 CRLF）
    return $content;
}

sub spew {
    my ($path, $content) = @_;
    open my $out, '>:raw', $path or die "$path: $!";
    print {$out} $content;
    close $out;
}

# ($相对路径, $补丁名, $已打过的判定正则, [[旧, 新], ...])
sub patch_file {
    my ($relative, $title, $applied_pattern, $edits) = @_;
    my $path = "$cpp_dir/$relative";
    my $content = slurp($path);
    return if $content =~ $applied_pattern;
    for my $edit (@$edits) {
        my ($old, $new) = @$edit;
        my $count = () = $content =~ /\Q$old\E/g;
        die "$relative: [$title] 期望命中 1 次，实际 $count 次:\n$old" unless $count == 1;
        $content =~ s/\Q$old\E/$new/;
    }
    spew($path, $content);
    print "  已打：$relative [$title]\n";
}

patch_file('7zip/UI/Console/MainAr.cpp', '入口改名', qr/zpack_7z_main_impl/, [[
    "int Z7_CDECL main\n(",
    "extern \"C\" int Z7_CDECL zpack_7z_main_impl\n(",
]]);

patch_file('7zip/UI/Console/MainAr.cpp', '不改宿主 DLL 搜索顺序', qr/zpack: DLL search order/, [[
    "    #ifdef _WIN32\n    My_SetDefaultDllDirectories();\n    #endif\n",
    "    // zpack: DLL search order belongs to the host process (SetDefaultDllDirectories is\n" .
    "    // process-wide and irreversible); the engine must not change it\n",
]]);

patch_file('7zip/UI/Console/Main.cpp', '不改宿主文件 API 代码页', qr/zpack: SetFileApisToOEM/, [[
    "  #if defined(_WIN32) && !defined(UNDER_CE)\n  SetFileApisToOEM();\n  #endif\n",
    "  // zpack: SetFileApisToOEM() is a process-wide switch; the engine must not flip it for the host\n" .
    "  // (7z itself uses only the W-family file APIs and does not depend on it)\n",
]]);

patch_file('7zip/UI/Console/Main.cpp', '命令行来源钩子', qr/ZpackTakeHostCommandLine/, [
    [
        "#include \"ConsoleClose.h\"\n",
        "#include \"ConsoleClose.h\"\n\n" .
        "// zpack: command line source for in-process host calls (ZpackEntry.cpp);\n" .
        "// false = not a host call (standalone 7zz form)\n" .
        "extern bool ZpackTakeHostCommandLine(UStringVector &commandStrings);\n",
    ],
    [
        "  NCommandLineParser::SplitCommandLine(GetCommandLineW(), commandStrings);\n",
        "  if (!ZpackTakeHostCommandLine(commandStrings))\n" .
        "    NCommandLineParser::SplitCommandLine(GetCommandLineW(), commandStrings);\n",
    ],
]);

patch_file('7zip/UI/Console/Console.mak', '入口对象进清单 (MSVC)', qr/\$O\\ZpackEntry\.obj/, [[
    '  $O\MainAr.obj \\' . "\n",
    '  $O\MainAr.obj \\' . "\n" . '  $O\ZpackEntry.obj \\' . "\n",
]]);

patch_file('7zip/Bundles/Alone2/makefile.gcc', '入口对象进清单 (MinGW GCC)', qr/\$O\/ZpackEntry\.o/, [[
    '  $O/MainAr.o \\' . "\n",
    '  $O/MainAr.o \\' . "\n" . '  $O/ZpackEntry.o \\' . "\n",
]]);

patch_file('7zip/7zip_gcc.mak', '入口对象编译规则 (MinGW GCC)', qr/\$O\/ZpackEntry\.o:/, [[
    "\$O/MainAr.o: ../../UI/Console/MainAr.cpp\n\t\$(CXX) \$(CXXFLAGS) \$<\n",
    "\$O/MainAr.o: ../../UI/Console/MainAr.cpp\n\t\$(CXX) \$(CXXFLAGS) \$<\n" .
    "\$O/ZpackEntry.o: ../../UI/Console/ZpackEntry.cpp\n\t\$(CXX) \$(CXXFLAGS) \$<\n",
]]);

# 宿主入口源文件每次覆盖拷贝（它是仓库里的文件，不是补丁）。
# 拷进树里的副本带 UTF-8 BOM：MSVC 在中文代码页下把无 BOM 的 UTF-8 中文注释读歪
# （行尾多字节吞掉换行，下一行声明跟着遭殃）
my $entry_dest = "$cpp_dir/7zip/UI/Console/ZpackEntry.cpp";
open my $src, '<:raw', $entry_source or die "$entry_source: $!";
local $/;
my $entry_content = <$src>;
close $src;
$entry_content =~ s/\r\n/\n/g;
$entry_content =~ s/^\xEF\xBB\xBF//;
spew($entry_dest, "\xEF\xBB\xBF" . $entry_content);
print "  已拷：7zip/UI/Console/ZpackEntry.cpp（带 BOM）\n";
