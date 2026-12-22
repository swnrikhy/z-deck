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
        // The bundled wireproxy engine is arm64 (fetched in CI as
        // jniLibs/arm64-v8a/libwireproxy.so, never committed).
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
            // wireproxy must be extracted to disk so it can be exec'd.
            useLegacyPackaging = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    implementation("androidx.webkit:webkit:1.12.1")
}
