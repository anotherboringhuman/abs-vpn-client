import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// Тестовая сборка (по умолчанию): отдельное имя пакета и название «ABS VPN Test»,
// подпись тестовым ключом с этого компьютера. Настоящий релиз (этап 11): ABS_RELEASE=1
// и ABS_KEYSTORE_PROPERTIES с путём к настоящему ключу. На GitHub ключа у сборки нет: ABS_UNSIGNED=1,
// APK подписывает следующий шаг (scripts/sign.mjs).
val absRelease = System.getenv("ABS_RELEASE") == "1"
val absUnsigned = absRelease && System.getenv("ABS_UNSIGNED") == "1"
val keystoreProperties = Properties().apply {
    if (absUnsigned) return@apply
    val path = System.getenv("ABS_KEYSTORE_PROPERTIES")
        ?: if (absRelease) {
            throw GradleException("ABS_RELEASE=1: укажите ABS_KEYSTORE_PROPERTIES с настоящим ключом подписи")
        } else {
            "${System.getProperty("user.home")}/.abs-vpn/test-keystore.properties"
        }
    val propFile = file(path)
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
        // Ключ лежит рядом с этим файлом: папку с ключами можно перенести на другой компьютер.
        getProperty("storeFile")?.let { setProperty("storeFile", propFile.parentFile.resolve(it).path) }
    }
}

android {
    compileSdk = 37
    namespace = "top.absvpn.client"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = if (absRelease) "top.absvpn.client" else "top.absvpn.client.test"
        resValue("string", "app_name", if (absRelease) "ABS VPN" else "ABS VPN Test")
        resValue("string", "main_activity_title", if (absRelease) "ABS VPN" else "ABS VPN Test")
        minSdk = 24
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    signingConfigs {
        create("release") {
            if (keystoreProperties.containsKey("storeFile")) {
                storeFile = file(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("storePassword")
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
            }
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            signingConfig = if (absUnsigned) null else signingConfigs.getByName("release")
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
        resValues = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))
