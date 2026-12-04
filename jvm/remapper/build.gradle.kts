// sz-remapper: finds the game's obfuscated classes and members by behaviour in the
// deobfuscated client and writes mappings. Built with `gradlew installDist`;
// sz remap runs build/install/sz-remapper/bin.

plugins {
    alias(libs.plugins.kotlin.jvm)
    application
}

kotlin {
    jvmToolchain(25)
}

dependencies {
    implementation(libs.asm)
    implementation(libs.asm.tree)
    implementation(libs.asm.commons)
    implementation(libs.asm.analysis)
    implementation(libs.asm.util)
    implementation(libs.picocli)
    implementation(libs.slf4j.api)
    runtimeOnly(libs.logback.classic)

    testImplementation(kotlin("test"))
}

application {
    mainClass = "sz.remapper.MainKt"
    applicationName = "sz-remapper"
    applicationDefaultJvmArgs = listOf("-Xmx6g")
}

tasks.test {
    useJUnitPlatform()
}
