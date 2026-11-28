plugins {
    alias(libs.plugins.kotlin.jvm)
    application
}

group = "remapper"
version = "0.1.0"

kotlin {
    jvmToolchain(23)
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
    mainClass = "remapper.MainKt"
    applicationDefaultJvmArgs = listOf("-Xmx6g")
}

tasks.test {
    useJUnitPlatform()
}
