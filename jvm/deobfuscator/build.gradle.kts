// sz-deobfuscator: the Java tool of step 2 (fix, check, transform, verify).
// Built with `gradlew installDist`; sz deobfuscate runs build/install/sz-deobfuscator/bin.

plugins {
    application
}

java {
    toolchain {
        languageVersion = JavaLanguageVersion.of(25)
    }
}

dependencies {
    implementation(libs.narumi.impl)
    implementation(libs.narumi.transformers)
    implementation(libs.vineflower)

    testImplementation(platform(libs.junit.bom))
    testImplementation(libs.junit.jupiter)
    testRuntimeOnly(libs.junit.launcher)
}

application {
    mainClass = "sz.deobfuscator.Main"
    applicationName = "sz-deobfuscator"

    // narumi keeps the whole base jar and its libraries (about 100 000 classes) in memory.
    applicationDefaultJvmArgs = listOf("-Xmx6g")
}

tasks.test {
    useJUnitPlatform()
}
