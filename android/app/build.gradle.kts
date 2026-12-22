plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val runNumber = System.getenv("GITHUB_RUN_NUMBER")?.toIntOrNull() ?: 1

android {
    namespace = "app.zdeck"
    compileSdk = 34

    defaultConfig {
        applicationId = "app.zdeck"
        minSdk = 26
        targetSdk = 34
        versionCode = runNumber
        versionName = "0.1.$runNumber"
        // arm64 only: the owner's phone and the bundled native
        // libraries (WireGuard tunnel library) target arm64-v8a.
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    signingConfigs {
        create("release") {
            // Keystore is generated once in CI and kept in the Actions
            // cache (never committed). Passwords here only protect that
            // cache copy; see build-android.yml.
            val ks = file("../.signing/zdeck.keystore")
            if (ks.exists()) {
                storeFile = ks
                storePassword = "zdeck-release"
                keyAlias = "zdeck"
                keyPassword = "zdeck-release"
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("release")
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
        resources {
            excludes += "/META-INF/{AL2.0,LGPL2.1}"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
        // The WireGuard tunnel library uses Java 8+ APIs; desugaring
        // keeps them working on minSdk 26 devices.
        isCoreLibraryDesugaringEnabled = true
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    implementation("androidx.webkit:webkit:1.12.1")
    // Official WireGuard embeddable tunnel library (Apache-2.0):
    // GoBackend behind Android VpnService, one system tunnel for
    // this app's traffic only. Same engine the owner's Muse Deck
    // proved on their phone. Do not downgrade to the 2021 builds.
    implementation("com.wireguard.android:tunnel:1.0.20260102")
    coreLibraryDesugaring("com.android.tools:desugar_jdk_libs:2.1.5")
}
