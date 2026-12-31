package com.lumen.app

import android.content.ComponentName
import android.content.Intent
import android.content.pm.PackageManager
import android.service.quicksettings.TileService
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.lumen.core.vpn.LumenTileService
import com.lumen.core.vpn.LumenVpnService
import com.lumen.core.vpn.VpnConfigStore
import com.lumen.core.vpn.VpnStartIntentFactory
import com.lumen.core.vpn.VpnStartParams
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import java.net.ServerSocket
import org.junit.Assume.assumeTrue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class QuickSettingsDeviceTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext

    // Explicitly opt in only on a fresh debug install. No VPN consent, real
    // profiles or internet connection are required for this SystemUI check.
    @Test fun toggleLocalProxyThroughSystemUi() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("testTileToggle") == "true")
        assumeTrue(context.packageName.endsWith(".debug") && !VpnConfigStore.hasStoredConfig(context))
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun command(args: String) {
            ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand("cmd statusbar $args"))
                .use { it.readBytes() }
        }
        fun awaitRunning(expected: Boolean) {
            val deadline = SystemClock.elapsedRealtime() + 12000
            while (LumenVpnService.isRunning.value != expected && SystemClock.elapsedRealtime() < deadline) {
                SystemClock.sleep(100)
            }
            assertEquals(expected, LumenVpnService.isRunning.value)
        }
        val tile = ComponentName(context, LumenTileService::class.java).flattenToString()
        val port = ServerSocket(0).use { it.localPort }
        val config = """{"inbounds":[{"type":"socks","listen":"127.0.0.1","listen_port":$port}],"outbounds":[{"type":"direct","tag":"direct"}]}"""
        VpnStartIntentFactory.persistStartParams(context, VpnStartParams(
            configJson = config, proxyOnly = true, localSocksPort = port))
        try {
            command("add-tile $tile")
            command("expand-settings")
            SystemClock.sleep(1800)
            command("click-tile $tile")
            awaitRunning(true)
            SystemClock.sleep(2000)
            assertTrue(LumenVpnService.isRunning.value)
            command("click-tile $tile")
            awaitRunning(false)
        } finally {
            command("collapse")
            command("remove-tile $tile")
            context.stopService(Intent(context, LumenVpnService::class.java))
            VpnConfigStore.clear(context)
        }
    }

    @Test
    fun longPressResolvesToMainActivityRegardlessOfLauncherAlias() {
        val intent = Intent(TileService.ACTION_QS_TILE_PREFERENCES).setPackage(context.packageName)
        assertEquals(ComponentName(context, MainActivity::class.java), intent.resolveActivity(context.packageManager))
    }

    @Test
    fun systemCanBindToToggleWhilePanelIsOpen() {
        val intent = Intent(TileService.ACTION_QS_TILE).setPackage(context.packageName)
        val info = requireNotNull(
            context.packageManager.resolveService(intent, PackageManager.GET_META_DATA)?.serviceInfo
        )
        assertEquals(LumenTileService::class.java.name, info.name)
        assertTrue(info.exported)
        assertEquals("android.permission.BIND_QUICK_SETTINGS_TILE", info.permission)
        assertTrue(info.metaData.getBoolean("android.service.quicksettings.TOGGLEABLE_TILE"))
        assertFalse(info.metaData.getBoolean(TileService.META_DATA_ACTIVE_TILE))
    }
}
