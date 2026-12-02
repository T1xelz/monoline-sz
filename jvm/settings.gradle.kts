// JVM parts of the project: deobfuscation (Java, narumi plugins) and, later, the remapper (Kotlin).
rootProject.name = "sz-jvm"

dependencyResolutionManagement {
    repositories {
        mavenCentral()
        // narumi is not published; JitPack builds it from GitHub at a pinned commit.
        maven("https://jitpack.io")
    }
}

include("deobfuscator")
