# Apache HttpClient includes optional desktop Kerberos/SPNEGO factories.
# XLEHttpClient does not register them on Android, where JGSS is unavailable.
-dontwarn org.ietf.jgss.GSSContext
-dontwarn org.ietf.jgss.GSSCredential
-dontwarn org.ietf.jgss.GSSException
-dontwarn org.ietf.jgss.GSSManager
-dontwarn org.ietf.jgss.GSSName
-dontwarn org.ietf.jgss.Oid

# Legacy Firebase Installations KTX receiver; the host uses FirebaseApp and FCM,
# not the old KTX extension. Its adapter is not rooted by the game keep list.
-dontwarn com.google.firebase.ktx.Firebase

# Commons Logging's optional desktop adapters are not game runtime entry points.
-dontwarn javax.servlet.ServletContextEvent
-dontwarn javax.servlet.ServletContextListener
-dontwarn org.apache.avalon.framework.logger.Logger
-dontwarn org.apache.log.Hierarchy
-dontwarn org.apache.log.Logger
-dontwarn org.apache.log4j.Level
-dontwarn org.apache.log4j.Logger
-dontwarn org.apache.log4j.Priority
