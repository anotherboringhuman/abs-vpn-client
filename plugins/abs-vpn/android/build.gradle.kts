import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "top.absvpn.vpn"
    compileSdk = 37

    defaultConfig {
        minSdk = 24
        consumerProguardFiles("consumer-rules.pro")
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

dependencies {
    implementation(project(":tauri-android"))
    // Activity и её ответы (окно «Разрешить VPN»): те же, что у оболочки Tauri.
    implementation("androidx.appcompat:appcompat:1.7.1")
    // Ядро Xray для Android (libXray, Go). Все вызовы — в Xray.kt, только в процессах :vpn и :probe.
    implementation(files("../../../core/bin/android/libXray.aar"))
    testImplementation("junit:junit:4.13.2")
    // В тестах на компьютере классов Android нет: настоящий JSONObject отдельно.
    testImplementation("org.json:json:20250517")
}
