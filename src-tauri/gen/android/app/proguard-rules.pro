# CopperGolem Android game host keep rules.
#
# The Minecraft Bedrock host is entered from native code and through reflection
# (AssetManager#addAssetPath, JNI method binding on com.mojang.minecraftpe.*),
# so neither R8 nor the resource shrinker may rename or drop it.

-keep class com.mojang.** { *; }
-keep class com.microsoft.xal.** { *; }
-keep class com.microsoft.xbox.** { *; }
# These are separate packages, not descendants of com.microsoft.xbox.
-keep class com.microsoft.xboxlive.** { *; }
-keep class com.microsoft.xboxtcui.** { *; }
# PlayFab resolves the Xbox HTTP bridge by name from JNI_OnLoad.
-keep class com.xbox.httpclient.** { *; }
-keep class com.microsoft.applications.** { *; }
-keep class com.microsoft.playfab.** { *; }
# SC registers JCA implementations by class name; com.madgag.spongycastle is the Maven group, not the Java package.
-keep class org.spongycastle.** { *; }
-keep class org.conscrypt.** { *; }
-keep class org.fmod.** { *; }

-keep class com.copperlamp.coppergolem.game.** { *; }
# Rust 通过类名调用系统代理桥（CopperNetworkBridge），R8 不能重命名或删除。
-keep class com.copperlamp.coppergolem.network.** { *; }
-keep class com.copperlamp.coppergolem.NativeSavePicker { *; }
-keep class org.levimc.launcher.util.NativeBridgeHelper { native <methods>; }

# JNI entry points resolved by name from libminecraftpe.so / libgxcore.so.
-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}

# Room generated implementations are referenced reflectively by Room_Impl lookup.
-keep class * extends androidx.room.RoomDatabase { <init>(); }
-keep @androidx.room.Entity class * { *; }

# Manifest-declared Mojang components instantiated by the framework.
-keep class com.mojang.minecraftpe.ImportService { *; }
-keep class com.mojang.minecraftpe.NotificationListenerService { *; }

-keepattributes SourceFile,LineNumberTable,Signature,Exceptions,InnerClasses,EnclosingMethod,*Annotation*,RuntimeVisibleAnnotations,AnnotationDefault
-dontwarn org.conscrypt.**
-dontwarn com.madgag.spongycastle.**
-dontwarn javax.naming.**
-dontwarn org.bouncycastle.**
-dontwarn org.openjsse.**
-dontwarn com.microsoft.**
-dontwarn com.mojang.**
