package social.localfirst.shell

import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import uniffi.lfs_core.Core

/**
 * Frontier F-7 — release stub (charter rule 7). The sync test's screen and
 * custody live in the debug source set only.
 */
object F7Debug {
    @Suppress("UNUSED_PARAMETER")
    suspend fun onLaunch(activity: ComponentActivity, c: Core) {}

    @Suppress("UNUSED_PARAMETER")
    @Composable
    fun Section(activity: ComponentActivity, core: () -> Core?) {}
}
