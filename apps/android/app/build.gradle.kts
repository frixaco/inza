import org.gradle.api.DefaultTask
import org.gradle.api.file.Directory
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction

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

val cardFixtures: Directory = rootProject.layout.projectDirectory.dir("../../crates/render/fixtures/cards")

android {
    namespace = "dev.inza.app"
    compileSdk = 36

    defaultConfig {
        applicationId = "dev.inza.app"
        minSdk = 28
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    testOptions {
        unitTests {
            isIncludeAndroidResources = true
            all { test ->
                // Screenshot tests read the fixtures straight from the Rust crate.
                test.inputs.dir(cardFixtures).withPathSensitivity(PathSensitivity.RELATIVE)
                test.systemProperty("inza.fixtures", cardFixtures.asFile.absolutePath)
                test.maxHeapSize = "2g"
                test.systemProperty("robolectric.graphicsMode", "NATIVE")
                test.systemProperty("robolectric.pixelCopyRenderMode", "hardware")
            }
        }
    }
}

androidComponents {
    onVariants { variant ->
        val copy = tasks.register<CopyCardFixtures>("copy${variant.name.replaceFirstChar { it.uppercase() }}CardFixtures") {
            fixturesDir.set(cardFixtures)
        }
        variant.sources.assets?.addGeneratedSourceDirectory(copy, CopyCardFixtures::outputDir)
    }
}

dependencies {
    implementation(project(":cardview"))
    implementation(platform(libs.compose.bom))
    implementation(libs.androidx.activity.compose)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.compose.ui.tooling.preview)
    debugImplementation(libs.compose.ui.tooling)
    debugImplementation(libs.compose.ui.test.manifest)

    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
    testImplementation(libs.androidx.test.core)
    testImplementation(libs.compose.ui.test.junit4)
    testImplementation(libs.roborazzi)
    testImplementation(libs.roborazzi.compose)
    testImplementation(libs.roborazzi.junit.rule)
}
