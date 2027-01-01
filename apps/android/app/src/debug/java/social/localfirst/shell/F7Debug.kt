package social.localfirst.shell

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.lfs_core.Core
import uniffi.lfs_core.F7Pending
import uniffi.lfs_core.F7Report
import uniffi.lfs_core.F7Step
import java.time.Instant

/**
 * Frontier F-7 — DEBUG SOURCE SET ONLY (charter rule 7); the release source
 * set has an empty stub. One encrypted test thread, synced with another device
 * through a relay. The rules are in the core (`f7_device.rs`).
 *
 * It has its own test identity, separate from the identity ceremony, with its
 * own wrap key. After every step, and after a relaunch, the secrets are saved
 * before the rows are committed, as in F-1. The network is used only while a
 * Start or Sync tap runs.
 *
 * Status goes to the screen and to logcat tag "F7": prefixes, counts, the test
 * messages, and the two codes, which are public. Never key bytes.
 */
object F7Debug {
    private const val TAG = "F7"
    private const val RELAY = "f7Relay"
    private val status: MutableState<String> = mutableStateOf("F-7: starting...")
    private val relay: MutableState<String> = mutableStateOf("")
    private val code: MutableState<String> = mutableStateOf("")
    // The devices the thread's starter may remove, one button each.
    private val removable: MutableState<List<String>> = mutableStateOf(emptyList())
    // Set and read on Main only. A step and its save must not interleave with another's.
    // Starts true: nothing may run before the stored thread is reloaded.
    private val busy: MutableState<Boolean> = mutableStateOf(true)

    /** IO thread, after initCore: reload the stored thread, then save its fresh secrets. */
    suspend fun onLaunch(activity: ComponentActivity, c: Core) {
        withContext(Dispatchers.Main) {
            busy.value = true
            val prefs = activity.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            // `adb shell am start --es f7relay ... --es f7code ...` fills the fields.
            relay.value = activity.intent?.getStringExtra("f7relay") ?: prefs.getString(RELAY, "") ?: ""
            code.value = activity.intent?.getStringExtra("f7code") ?: ""
        }
        val line = try {
            if (!c.f7Present()) {
                "F-7: not set up (tap Set up)"
            } else {
                val seed = F7Custody.seed(activity)
                val secrets = F7Custody.secrets(activity)
                if (seed == null || secrets == null) {
                    "F-7: a thread is stored, but its secrets are missing; erase to start over"
                } else {
                    finish(activity, c, c.f7Restore(seed, secrets))
                }
            }
        } catch (e: Throwable) {
            "F-7 reload error: ${e.message}"
        }
        publish(line)
    }

    @Composable
    fun Section(activity: ComponentActivity, core: () -> Core?) {
        var name by remember { mutableStateOf("Android") }
        var text by remember { mutableStateOf("") }
        var eraseArmed by remember { mutableStateOf(false) }
        var removeArmed by remember { mutableStateOf("") }
        val ready = !busy.value

        fun act(label: String, step: F7Step, after: () -> Unit = {}) {
            val c = core() ?: run { status.value = "F-7: core not open"; return }
            if (busy.value) return
            busy.value = true
            eraseArmed = false
            removeArmed = ""
            status.value = "F-7: $label..."
            activity.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(RELAY, relay.value).apply()
            activity.lifecycleScope.launch(Dispatchers.IO) {
                var ok = false
                val out = try {
                    finish(activity, c, c.f7Run(step)).also { ok = true }
                } catch (e: Throwable) {
                    "F-7 $label failed: ${e.message}"
                }
                publish(out)
                if (ok) withContext(Dispatchers.Main) { after() }
            }
        }

        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("F-7 sync test (frontier, debug build only)", style = MaterialTheme.typography.titleMedium)
            Text(status.value, style = MaterialTheme.typography.bodySmall)
            OutlinedTextField(
                value = relay.value,
                onValueChange = { relay.value = it },
                label = { Text("Relay link") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(enabled = ready, onClick = { act("set up", F7Step.Setup(false)) }) { Text("Set up") }
                Button(enabled = ready, onClick = { act("start", F7Step.Start(relay.value)) }) { Text("Start thread") }
                Button(enabled = ready, onClick = { act("sync", F7Step.Sync(relay.value)) }) { Text("Sync") }
            }
            OutlinedTextField(
                value = code.value,
                onValueChange = { code.value = it },
                label = { Text("Code") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(enabled = ready, onClick = { act("my code", F7Step.Card) { copy(activity) } }) { Text("Copy my code") }
                Button(enabled = ready, onClick = { act("add", F7Step.Add(code.value)) { copy(activity) } }) { Text("Add device") }
                Button(enabled = ready, onClick = { act("join", F7Step.Join(code.value)) }) { Text("Join") }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(enabled = ready, onClick = { paste(activity) }) { Text("Paste code") }
                Button(enabled = ready, onClick = {
                    if (eraseArmed) act("erase", F7Step.Setup(true)) else eraseArmed = true
                }) { Text(if (eraseArmed) "Tap again to erase" else "Erase and set up again") }
            }
            removable.value.forEach { device ->
                Button(enabled = ready, onClick = {
                    if (removeArmed == device) act("remove", F7Step.Remove(device)) else removeArmed = device
                }) { Text(if (removeArmed == device) "Tap again to remove $device" else "Remove $device") }
            }
            OutlinedTextField(
                value = name,
                onValueChange = { name = it },
                label = { Text("Name") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = text,
                onValueChange = { text = it },
                label = { Text("Message") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Button(enabled = ready && text.isNotBlank(), onClick = {
                act("write", F7Step.Write(name, text, Instant.now().toString())) { text = "" }
            }) { Text("Write") }
            HorizontalDivider()
        }
    }

    /** IO thread. Save the secrets, then commit the rows. A code goes to the Code field. */
    private suspend fun finish(ctx: Context, c: Core, p: F7Pending): String {
        if (!F7Custody.save(ctx, p.deviceSeed, p.prekeySecrets)) {
            return "F-7: SECRETS NOT SAVED, so nothing was stored; close the app and open it again"
        }
        c.f7Commit()
        withContext(Dispatchers.Main) { removable.value = p.report.removable }
        p.code?.let {
            Log.i(TAG, "code $it")
            withContext(Dispatchers.Main) { code.value = it }
        }
        return text(p.report) + (if (p.code != null) "\ncode copied, and shown in the Code field" else "")
    }

    private fun text(r: F7Report): String {
        val sb = StringBuilder("F-7: ${r.done}")
        sb.append("\ndevice ${r.devicePrefix} · ${r.thread} · state ${r.state}")
        sb.append("\nmessages ${r.messages.size} · sealed ${r.sealed} · refused ${r.refused} · pending ${r.pending}")
        sb.append("\nkey events ${r.keyEvents} · changes ${r.commits} · secret pairs ${r.secretPairs}")
        r.messages.forEach { sb.append("\n  ${it.name}: ${it.text}") }
        return sb.toString()
    }

    private fun clipboard(ctx: Context) = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager

    private fun copy(ctx: Context) = clipboard(ctx).setPrimaryClip(ClipData.newPlainText("F-7 code", code.value))

    private fun paste(ctx: Context) {
        clipboard(ctx).primaryClip?.takeIf { it.itemCount > 0 }?.let { code.value = it.getItemAt(0).coerceToText(ctx).toString() }
    }

    private suspend fun publish(line: String) {
        line.lines().forEach { Log.i(TAG, it) }
        withContext(Dispatchers.Main) {
            status.value = line
            busy.value = false
        }
    }
}

object F7Custody : DebugCustody("lfs-f7-wrap", "f7DeviceSeed", "f7PrekeySecrets")
