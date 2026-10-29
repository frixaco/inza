plugins {
    alias(libs.plugins.android.test)
}

/**
 * Macrobenchmarks of the app's hot paths on a seeded 30 000-note collection
 * (app/src/benchmark/.../BenchmarkSeed.kt), and the baseline profile
 * generator. Run on a device or emulator:
 *
 *     ./gradlew :benchmark:connectedBenchmarkAndroidTest
 *
 * or install both APKs and run `am instrument` (see HotPaths). Results go
 * to the device's `/sdcard/Android/media/dev.inza.benchmark/`.
 */
android {
    namespace = "dev.inza.benchmark"
    compileSdk = 36

    defaultConfig {
        minSdk = 28
        targetSdk = 36
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        // The project's emulators are the benchmark devices; their numbers are compared only with each other.
        testInstrumentationRunnerArguments["androidx.benchmark.suppressErrors"] = "EMULATOR,LOW-BATTERY,UNLOCKED"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildTypes {
        create("benchmark") {
            isDebuggable = true
            signingConfig = signingConfigs.getByName("debug")
            matchingFallbacks += "release"
        }
    }

    targetProjectPath = ":app"
    experimentalProperties["android.experimental.self-instrumenting"] = true
}

androidComponents {
    beforeVariants(selector().all()) { it.enable = it.buildType == "benchmark" }
}

dependencies {
    implementation(libs.androidx.test.ext.junit)
    implementation(libs.benchmark.macro.junit4)
    implementation(libs.uiautomator)
    // Perfetto SDK tracing, so composable functions show in traces (fullTracing).
    implementation(libs.androidx.tracing.perfetto)
    implementation(libs.androidx.tracing.perfetto.binary)
}
