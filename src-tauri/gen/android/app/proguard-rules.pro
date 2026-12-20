# App-owned entry points. Release game runtime classes are kept by the
# generated rules from the resolved :minecraft dependency graph.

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
