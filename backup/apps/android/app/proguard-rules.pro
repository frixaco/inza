# The UniFFI bindings (dev.inza.ffi) call the core through JNA, which finds
# structures, callbacks, and their fields by reflection.
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.** { *; }
-keep class dev.inza.ffi.** { *; }
-dontwarn java.awt.**
