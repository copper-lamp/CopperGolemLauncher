package com.copperlamp.coppergolem.game;

import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

/** Reads DT_NEEDED from an Android ARM64 shared object without mapping or loading it. */
final class CopperElfDependencies {
    private record Segment(long type, long offset, long address, long fileSize) {}

    private CopperElfDependencies() {}

    static boolean isLibraryName(String name) {
        return name.length() <= 255 && name.matches("[A-Za-z0-9_][A-Za-z0-9_.+\\-]*\\.so(?:\\.[A-Za-z0-9_.+\\-]+)?");
    }

    static List<String> read(File file) throws IOException {
        try (RandomAccessFile in = new RandomAccessFile(file, "r")) {
            check(in.length() >= 64 && in.readInt() == 0x7f454c46
                    && in.readUnsignedByte() == 2 && in.readUnsignedByte() == 1, "not ELF64 LE");
            in.seek(16);
            check(u16(in) == 3 && u16(in) == 183, "not an ARM64 shared object");
            in.seek(32);
            long headers = u64(in);
            in.seek(54);
            int entrySize = u16(in), count = u16(in);
            check(entrySize == 56 && count > 0 && count <= 1024, "invalid program headers");
            check(range(headers, (long) entrySize * count, in.length()), "truncated program headers");
            List<Segment> loads = new ArrayList<>();
            Segment dynamic = null;
            for (int i = 0; i < count; i++) {
                in.seek(headers + (long) entrySize * i);
                long type = Integer.toUnsignedLong(Integer.reverseBytes(in.readInt()));
                if (type != 1 && type != 2) continue;
                in.skipBytes(4);
                long offset = u64(in), address = u64(in);
                in.skipBytes(8);
                long size = u64(in);
                check(range(offset, size, in.length()), "truncated segment");
                Segment segment = new Segment(type, offset, address, size);
                if (type == 1) loads.add(segment);
                else dynamic = segment;
            }
            check(dynamic != null && dynamic.fileSize >= 16 && dynamic.fileSize <= 65536, "invalid PT_DYNAMIC");
            long strtab = -1, strSize = -1;
            List<Long> needed = new ArrayList<>();
            boolean terminated = false;
            in.seek(dynamic.offset);
            for (long i = 0; i + 16 <= dynamic.fileSize; i += 16) {
                long tag = Long.reverseBytes(in.readLong()), value = Long.reverseBytes(in.readLong());
                if (tag == 0) { terminated = true; break; }
                if (tag == 1) needed.add(value);
                if (tag == 5) strtab = value;
                if (tag == 10) strSize = value;
            }
            check(terminated, "unterminated PT_DYNAMIC");
            if (needed.isEmpty()) return new ArrayList<>();
            check(strtab >= 0 && strSize > 0, "missing dynamic string table");
            long strings = -1;
            for (Segment load : loads) {
                if (strtab >= load.address && range(strtab - load.address, strSize, load.fileSize)) {
                    strings = load.offset + (strtab - load.address);
                    break;
                }
            }
            check(strings >= 0, "dynamic string table outside file-backed segment");
            Set<String> names = new LinkedHashSet<>();
            for (long offset : needed) {
                check(offset >= 0 && offset < strSize, "invalid DT_NEEDED offset");
                in.seek(strings + offset);
                var name = new StringBuilder();
                boolean ended = false;
                for (long i = offset; i < strSize && name.length() <= 255; i++) {
                    int next = in.readUnsignedByte();
                    if (next == 0) { ended = true; break; }
                    name.append((char) next);
                }
                check(ended && isLibraryName(name.toString()), "invalid DT_NEEDED name");
                names.add(name.toString());
            }
            return new ArrayList<>(names);
        } catch (IOException e) {
            throw new IOException(file.getName() + ": " + e.getMessage(), e);
        }
    }

    private static boolean range(long start, long size, long limit) {
        return start >= 0 && size >= 0 && start <= limit && size <= limit - start;
    }

    private static int u16(RandomAccessFile in) throws IOException {
        return Short.toUnsignedInt(Short.reverseBytes(in.readShort()));
    }

    private static long u64(RandomAccessFile in) throws IOException {
        return Long.reverseBytes(in.readLong());
    }

    private static void check(boolean ok, String detail) throws IOException {
        if (!ok) throw new IOException(detail);
    }
}
