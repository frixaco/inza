import org.gradle.api.DefaultTask
import org.gradle.api.file.Directory
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.ListProperty
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.Internal
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import org.gradle.process.ExecOperations
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import javax.inject.Inject

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.roborazzi)
}

/**
 * Copies the expected card trees of crates/render/fixtures/cards into the
 * app's assets as fixtures/<name>.json. The Rust crate stays the source.
 */
abstract class CopyCardFixtures : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val fixturesDir: DirectoryProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun copy() {
        val out = outputDir.get().asFile.resolve("fixtures")
        out.deleteRecursively()
        out.mkdirs()
        fixturesDir.get().asFile
            .listFiles { file -> file.name.endsWith(".expected.json") }!!
            .sortedBy { it.name }
            .forEach { it.copyTo(out.resolve(it.name.removeSuffix(".expected.json") + ".json")) }
    }
}

/** Packs the DECK_DESIGN §13 example deck as `sample/<name>.zip` in the app's assets ("Try a sample deck"). */
abstract class ZipSampleDeck : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val deckDir: DirectoryProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun zip() {
        val root = deckDir.get().asFile
        val out = outputDir.get().asFile.resolve("sample")
        out.deleteRecursively()
        out.mkdirs()
        ZipOutputStream(out.resolve("${root.name}.zip").outputStream()).use { zip ->
            root.walkTopDown().filter { it.isFile }.sortedBy { it.relativeTo(root).invariantSeparatorsPath }.forEach { file ->
                // deck.yaml at the archive root (DECK_DESIGN §1); fixed times keep the zip reproducible.
                zip.putNextEntry(ZipEntry(file.relativeTo(root).invariantSeparatorsPath).apply { time = 0L })
                file.inputStream().use { it.copyTo(zip) }
                zip.closeEntry()
            }
        }
    }
}

/**
 * Builds inza-ffi (crates/ffi) for Android with cargo-ndk into
 * `<outputDir>/<abi>/libinza_ffi.so`. Cargo tracks its own inputs, so the
 * task always runs; an unchanged library leaves packaging up to date.
 */
abstract class CargoNdkBuild @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:Input abstract val abis: ListProperty<String>
    @get:Input abstract val platform: Property<Int>
    @get:Input abstract val cargo: Property<String>
    @get:Internal abstract val repoDir: DirectoryProperty
    @get:Internal abstract val ndkDir: DirectoryProperty
    @get:Internal abstract val cargoTargetDir: Property<String>
    @get:Internal abstract val jobs: Property<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun build() {
        val args = mutableListOf(cargo.get(), "ndk")
        for (abi in abis.get()) args += listOf("-t", abi)
        args += listOf("-P", platform.get().toString(), "-o", outputDir.get().asFile.absolutePath)
        args += listOf("build", "-p", "inza-ffi", "--lib", "--release")
        exec.exec {
            commandLine(args)
            workingDir = repoDir.get().asFile
            environment("ANDROID_NDK_HOME", ndkDir.get().asFile.absolutePath)
            environment("CARGO_TARGET_DIR", cargoTargetDir.get())
            environment("CARGO_BUILD_JOBS", jobs.get())
        }
    }
}

/**
 * Builds inza-ffi for this machine, so JVM unit tests run the real core
 * (UniFFI loads it through `uniffi.component.inza_ffi.libraryOverride`).
 */
abstract class CargoHostBuild @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:Input abstract val cargo: Property<String>
    @get:Internal abstract val repoDir: DirectoryProperty
    @get:Internal abstract val cargoTargetDir: Property<String>
    @get:Internal abstract val jobs: Property<String>

    @TaskAction
    fun build() {
        exec.exec {
            commandLine(cargo.get(), "build", "-p", "inza-ffi", "--lib", "--release")
            workingDir = repoDir.get().asFile
            environment("CARGO_TARGET_DIR", cargoTargetDir.get())
            environment("CARGO_BUILD_JOBS", jobs.get())
        }
    }
}

/** Generates the UniFFI Kotlin bindings from the built library (library mode). */
abstract class UniffiKotlinBindings @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val libsDir: DirectoryProperty

    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val config: RegularFileProperty

    @get:Input abstract val cargo: Property<String>
    @get:Internal abstract val repoDir: DirectoryProperty
    @get:Internal abstract val cargoTargetDir: Property<String>
    @get:Internal abstract val jobs: Property<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun generate() {
        val library = libsDir.get().asFile.walkTopDown().first { it.name == "libinza_ffi.so" }
        val out = outputDir.get().asFile
        out.deleteRecursively()
        exec.exec {
            commandLine(
                cargo.get(), "run", "-q", "-p", "inza-ffi", "--features", "bindgen", "--bin", "uniffi-bindgen", "--",
                "generate", "--library", library.absolutePath, "--language", "kotlin", "--no-format",
                "--config", config.get().asFile.absolutePath, "--out-dir", out.absolutePath,
            )
            workingDir = repoDir.get().asFile
            environment("CARGO_TARGET_DIR", cargoTargetDir.get())
            environment("CARGO_BUILD_JOBS", jobs.get())
        }
    }
}

val repo: Directory = rootProject.layout.projectDirectory.dir("../..")
val cardFixtures: Directory = repo.dir("crates/render/fixtures/cards")
val sampleDeck: Directory = repo.dir("crates/deck/tests/fixtures/kaishi")
val minSdkVersion = 28

// -Pinza.abis=arm64-v8a limits the native build; -Pinza.cargo=/path/to/cargo picks cargo.
val rustAbis = providers.gradleProperty("inza.abis").orElse("arm64-v8a,x86_64").map { it.split(',').map(String::trim) }
val cargoBin = providers.gradleProperty("inza.cargo").orElse("cargo")
val cargoTarget = providers.environmentVariable("CARGO_TARGET_DIR").orElse(repo.dir(".targets/android").asFile.absolutePath)
val cargoJobs = providers.environmentVariable("CARGO_BUILD_JOBS").orElse("4")
val hostLibrary = cargoTarget.map { dir ->
    val os = System.getProperty("os.name").lowercase()
    "$dir/release/" + if ("mac" in os) "libinza_ffi.dylib" else if ("windows" in os) "inza_ffi.dll" else "libinza_ffi.so"
}

val cargoHost = tasks.register<CargoHostBuild>("cargoHost") {
    cargo.set(cargoBin)
    repoDir.set(repo)
    cargoTargetDir.set(cargoTarget)
    jobs.set(cargoJobs)
    doNotTrackState("cargo tracks the Rust inputs itself")
}

android {
    namespace = "dev.inza.app"
    compileSdk = 36
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "dev.inza.app"
        minSdk = minSdkVersion
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        // The OAuth client of the issuer behind the server (-Pinza.clientId=...); empty for the dev issuer.
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        // Only the ABIs the core is built for: JNA brings its library for more, which could not load the core.
        ndk { abiFilters += rustAbis.get() }
        buildConfigField("String", "OAUTH_CLIENT_ID", "\"${providers.gradleProperty("inza.clientId").getOrElse("")}\"")
    }

    buildFeatures {
        buildConfig = true
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
        // The release build, signed with the debug key and with a seed provider
        // (src/benchmark), for the macrobenchmarks in :benchmark.
        create("benchmark") {
            initWith(getByName("release"))
            proguardFile("benchmark-rules.pro")
            signingConfig = signingConfigs.getByName("debug")
            matchingFallbacks += "release"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    testOptions {
        unitTests {
            isIncludeAndroidResources = true
            // Plain JVM tests of the core facade pass through its trace sections (android.os.Trace).
            isReturnDefaultValues = true
            all { test ->
                // Screenshot tests read the fixtures straight from the Rust crate.
                test.inputs.dir(cardFixtures).withPathSensitivity(PathSensitivity.RELATIVE)
                test.systemProperty("inza.fixtures", cardFixtures.asFile.absolutePath)
                // The real core, built for this machine, and the sample deck for tests that import it.
                test.dependsOn(cargoHost)
                test.systemProperty("uniffi.component.inza_ffi.libraryOverride", hostLibrary.get())
                test.systemProperty("inza.sampleDeck", sampleDeck.asFile.absolutePath)
                test.maxHeapSize = "2g"
                test.systemProperty("robolectric.graphicsMode", "NATIVE")
                test.systemProperty("robolectric.pixelCopyRenderMode", "hardware")
            }
        }
    }
}

androidComponents {
    val ndkDirectory = sdkComponents.ndkDirectory
    onVariants { variant ->
        val name = variant.name.replaceFirstChar { it.uppercase() }
        // Only the debug gallery shows the fixtures.
        if (variant.buildType == "debug") {
            val copy = tasks.register<CopyCardFixtures>("copy${name}CardFixtures") {
                fixturesDir.set(cardFixtures)
            }
            variant.sources.assets?.addGeneratedSourceDirectory(copy, CopyCardFixtures::outputDir)
        }

        val sample = tasks.register<ZipSampleDeck>("zip${name}SampleDeck") {
            deckDir.set(sampleDeck)
        }
        variant.sources.assets?.addGeneratedSourceDirectory(sample, ZipSampleDeck::outputDir)

        val rust = tasks.register<CargoNdkBuild>("cargoNdk$name") {
            abis.set(rustAbis)
            platform.set(minSdkVersion)
            cargo.set(cargoBin)
            repoDir.set(repo)
            ndkDir.set(ndkDirectory)
            cargoTargetDir.set(cargoTarget)
            jobs.set(cargoJobs)
            doNotTrackState("cargo tracks the Rust inputs itself")
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(rust, CargoNdkBuild::outputDir)

        val bindings = tasks.register<UniffiKotlinBindings>("uniffiBindings$name") {
            libsDir.set(rust.flatMap { it.outputDir })
            config.set(layout.projectDirectory.file("uniffi.toml"))
            cargo.set(cargoBin)
            repoDir.set(repo)
            cargoTargetDir.set(cargoTarget)
            jobs.set(cargoJobs)
        }
        variant.sources.kotlin?.addGeneratedSourceDirectory(bindings, UniffiKotlinBindings::outputDir)
    }
}

dependencies {
    implementation(project(":cardview"))
    implementation(platform(libs.compose.bom))
    implementation(libs.androidx.activity.compose)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.okhttp)
    implementation(libs.androidsvg)
    implementation(libs.androidx.tracing)
    // Installs the baseline profile (src/main/baseline-prof.txt) where no store does.
    implementation(libs.profileinstaller)
    // Composable functions as trace sections, for the recomposition counts of :benchmark.
    "benchmarkImplementation"(platform(libs.compose.bom))
    "benchmarkImplementation"(libs.compose.runtime.tracing)
    // UniFFI's Kotlin bindings call the native library through JNA.
    implementation("${libs.jna.get()}@aar")
    implementation(libs.compose.ui.tooling.preview)
    debugImplementation(libs.compose.ui.tooling)
    debugImplementation(libs.compose.ui.test.manifest)

    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.junit)
    // JNA's jar carries the host's native dispatch library, which the Android aar does not.
    testImplementation(libs.jna)
    testImplementation(libs.robolectric)
    testImplementation(libs.androidx.test.core)
    testImplementation(libs.compose.ui.test.junit4)
    testImplementation(libs.roborazzi)
    testImplementation(libs.roborazzi.compose)
    testImplementation(libs.roborazzi.junit.rule)
    testImplementation(libs.okhttp.mockwebserver)
    testImplementation(libs.kotlinx.coroutines.test)

    // Instrumented tests on an emulator. The server tests of EndToEndTest also need a local server
    // with the development issuer (docker-compose.yml), reached from the emulator at 10.0.2.2:
    //   adb shell am instrument -w -e server http://10.0.2.2:<port> dev.inza.app.test/androidx.test.runner.AndroidJUnitRunner
    androidTestImplementation(platform(libs.compose.bom))
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.espresso.intents)
    androidTestImplementation(libs.compose.ui.test.junit4)
}
