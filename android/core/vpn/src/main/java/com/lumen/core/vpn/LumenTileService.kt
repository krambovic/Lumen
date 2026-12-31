package com.lumen.core.vpn

import android.app.PendingIntent
import android.content.Intent
import android.graphics.drawable.Icon
import android.net.VpnService
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch

internal enum class TileStatus(val active: Boolean, val labelRes: Int) {
    OFF(false, R.string.tile_disconnected),
    STARTING(true, R.string.tile_connecting),
    ON(true, R.string.tile_connected),
    STOPPING(false, R.string.tile_disconnecting);

    companion object {
        fun fromService(running: Boolean, starting: Boolean) = when {
            running -> ON
            starting -> STARTING
            else -> OFF
        }
    }
}

class LumenTileService : TileService() {

    private val serviceScope = CoroutineScope(Dispatchers.Main + SupervisorJob())
    private var listeningJob: Job? = null
    private var feedbackJob: Job? = null

    private fun serviceStatus() = TileStatus.fromService(
        LumenVpnService.isRunning.value, LumenVpnService.isStarting.value
    )

    override fun onStartListening() {
        super.onStartListening()
        listeningJob?.cancel()
        val initial = serviceStatus()
        if (feedbackJob?.isActive != true) updateTileState(initial)
        listeningJob = serviceScope.launch {
            var previous = initial
            combine(LumenVpnService.isRunning, LumenVpnService.isStarting) { running, starting ->
                TileStatus.fromService(running, starting)
            }.collect { state ->
                // Some shells dispatch the tap before the first flow emission.
                if (state == previous) return@collect
                previous = state
                feedbackJob?.cancel()
                updateTileState(state)
            }
        }
    }

    override fun onStopListening() {
        super.onStopListening()
        listeningJob?.cancel()
        listeningJob = null
        feedbackJob?.cancel()
    }

    override fun onDestroy() {
        super.onDestroy()
        serviceScope.cancel()
    }

    override fun onClick() {
        super.onClick()
        if (feedbackJob?.isActive == true) return
        if (serviceStatus().active) {
            // STOP targets an existing service. It never calls startForeground().
            if (runCatching { startService(VpnStartIntentFactory.buildStopIntent(this)) }.getOrNull() != null) {
                showPending(TileStatus.STOPPING)
            } else {
                openApp()
            }
            return
        }
        // VPN consent and a generated config only exist in the app; starting
        // without either leaves the tile ACTIVE while the service fails silently.
        val started = runCatching {
            if (!VpnStartIntentFactory.hasUsableConfig(this)) return@runCatching false
            val params = VpnStartIntentFactory.startParamsFromPrefs(this)
            if (!params.proxyOnly && VpnService.prepare(this) != null) return@runCatching false
            startForegroundService(VpnStartIntentFactory.buildStartIntent(this, params)) != null
        }.getOrDefault(false)
        if (started) {
            showPending(TileStatus.STARTING)
        } else {
            openApp()
        }
    }

    private fun openApp() {
        try {
            val launch = packageManager.getLaunchIntentForPackage(packageName)
                ?: Intent(ACTION_QS_TILE_PREFERENCES).setPackage(packageName)
            launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                val pending = PendingIntent.getActivity(
                    this,
                    0,
                    launch,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
                )
                startActivityAndCollapse(pending)
            } else {
                @Suppress("DEPRECATION")
                startActivityAndCollapse(launch)
            }
        } catch (error: RuntimeException) {
            android.util.Log.w("LumenTile", "Could not open Lumen from Quick Settings", error)
        }
    }

    // A service request can be rejected before either StateFlow changes.
    private fun showPending(status: TileStatus) {
        feedbackJob?.cancel()
        updateTileState(status)
        feedbackJob = serviceScope.launch {
            delay(2_000)
            updateTileState(serviceStatus())
        }
    }

    private fun updateTileState(status: TileStatus) {
        // A disappearing SystemUI binding can race the last service callback.
        val tile = runCatching { qsTile }.getOrNull() ?: return
        val description = getString(status.labelRes)
        tile.state = if (status.active) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        val name = getString(R.string.lumen_service_name)
        tile.label = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) name else "$name · $description"
        tile.icon = Icon.createWithResource(this, R.drawable.ic_qs_lumen)
        tile.contentDescription = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            name
        } else {
            "$name, $description"
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.subtitle = description
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            tile.stateDescription = description
        }
        runCatching { tile.updateTile() }
        // Must be explicit, otherwise Android 8+ drops it before it reaches the
        // manifest declared widget receivers.
        runCatching {
            sendBroadcast(
                Intent(LumenVpnService.WIDGET_UPDATE_ACTION).setPackage(packageName)
            )
        }
    }
}
