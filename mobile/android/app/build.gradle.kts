plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "dev.bunshn.mobile"
    compileSdk = 36
    buildToolsVersion = "36.1.0"

    defaultConfig {
        applicationId = "dev.bunshn.mobile"
        minSdk = 26
        targetSdk = 36
        versionCode = 11
        // The one version: the workspace version in Cargo.toml (docs/RELEASING.md).
        versionName = Regex("(?m)^version = \"(.+)\"").find(rootDir.resolve("../Cargo.toml").readText())!!.groupValues[1]
    }
    buildTypes {
        release {
            // shortcut: signed with the debug key, give it a real key before a store release.
            signingConfig = signingConfigs.getByName("debug")
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true }
    // One APK per ABI: arm64 for phones, x86_64 for the emulator.
    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "x86_64")
            isUniversalApk = false
        }
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.05.00"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-core")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    // The Rust core's bindings (UniFFI) call it through JNA.
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    implementation("com.mikepenz:multiplatform-markdown-renderer-m3:0.35.0")
    // Camera for the pairing QR code; the Rust core reads the code.
    implementation("androidx.camera:camera-camera2:1.4.2")
    implementation("androidx.camera:camera-lifecycle:1.4.2")
    implementation("androidx.camera:camera-view:1.4.2")
}
