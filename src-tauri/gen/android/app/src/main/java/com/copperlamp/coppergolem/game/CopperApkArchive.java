package com.copperlamp.coppergolem.game;

import java.io.File;
import java.io.IOException;
import java.util.zip.ZipEntry;
import java.util.zip.ZipException;
import java.util.zip.ZipFile;

/** Identify the archive format independently of the SAF provider's name and MIME. */
final class CopperApkArchive {
    private CopperApkArchive() {}

    static String extension(File file) throws IOException {
        try (ZipFile zip = new ZipFile(file)) {
            if (isFile(zip.getEntry("AndroidManifest.xml"))) return "apk";
            if (baseEntry(zip) != null) return "apks";
            throw new IOException("所选归档不是 APK 或 APKS（缺少 AndroidManifest.xml 或 base.apk）");
        } catch (ZipException error) {
            throw new IOException("所选文件不是有效的 APK 或 APKS 归档", error);
        }
    }

    static ZipEntry baseEntry(ZipFile zip) throws IOException {
        ZipEntry base = null;
        var entries = zip.entries();
        while (entries.hasMoreElements()) {
            ZipEntry entry = entries.nextElement();
            String name = entry.getName();
            // Match the Rust split reader: root-level APKs with a lowercase .apk suffix.
            if (name.endsWith(".apk") && name.equalsIgnoreCase("base.apk")) {
                if (base != null || !isFile(entry)) throw new IOException("APKS 的 base.apk 重复或为空");
                base = entry;
            }
        }
        return base;
    }

    private static boolean isFile(ZipEntry entry) {
        return entry != null && !entry.isDirectory() && entry.getSize() > 0;
    }
}
