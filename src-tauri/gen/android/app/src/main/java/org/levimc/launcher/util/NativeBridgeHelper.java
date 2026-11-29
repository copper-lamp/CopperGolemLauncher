package org.levimc.launcher.util;

/** JVM names and signatures required by the packaged gxcore binary. */
public final class NativeBridgeHelper {
    private NativeBridgeHelper() {}

    public static native boolean nativeScanImage(String inputPath);

    public static native boolean nativeRewriteImage(String inputPath, String outputPath);

    public static native void nativeBootstrapGxCore();
}
