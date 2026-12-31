package com.lumen.core.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TileStatusTest {
    @Test
    fun failedStartReturnsToOffWithoutEverRunning() {
        assertEquals(TileStatus.STARTING, TileStatus.fromService(false, true))
        assertEquals(TileStatus.OFF, TileStatus.fromService(false, false))
    }

    @Test
    fun runningTakesPrecedenceWhileStartupFinishes() {
        assertEquals(TileStatus.ON, TileStatus.fromService(true, true))
        assertEquals(TileStatus.ON, TileStatus.fromService(true, false))
    }

    @Test
    fun clickChangesHighlightWhileWaitingForService() {
        assertTrue(TileStatus.STARTING.active)
        assertTrue(TileStatus.ON.active)
        assertFalse(TileStatus.STOPPING.active)
        assertFalse(TileStatus.OFF.active)
    }
}
