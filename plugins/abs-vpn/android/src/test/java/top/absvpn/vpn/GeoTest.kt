package top.absvpn.vpn

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** То же, что `Store::due` в crates/abs-geo: обе стороны решают одинаково. */
class GeoTest {
    private val hour = 60 * 60 * 1000L
    private val now = 1_798_000_000_000L

    @Test
    fun asksOnceADay() {
        assertTrue("ещё не спрашивали", Geo.due(0, now))
        assertFalse(Geo.due(now + hour, now))
        assertTrue(Geo.due(now, now))
    }

    @Test
    fun clockMovedBackDoesNotStopUpdates() {
        assertFalse(Geo.due(now + 24 * hour, now))
        assertTrue(Geo.due(now + 25 * hour, now))
    }

    private fun state(dir: String, origin: String = "7", geoip: String = IP, geosite: String = SITE) =
        """{"next_at":1,"doubt_since":null,"current":{"dir":"$dir","origin":"$origin","geoip":"$geoip","geosite":"$geosite"}}"""

    /** Повреждённая, подменённая или чужая база не применяется: остаются вшитые. */
    @Test
    fun onlyWholeOwnBasesAreUsed() {
        val root = File.createTempFile("abs-geo", "").apply { delete() }
        val dir = File(root, "00ff").apply { mkdirs() }
        val stateFile = File(root, "state.json")
        try {
            File(dir, "geoip.dat").writeText("ip")
            File(dir, "geosite.dat").writeText("site")
            assertNull("записи ещё нет", Geo.downloaded(root, "7"))
            stateFile.writeText(state("00ff"))
            assertEquals(dir.path, Geo.downloaded(root, "7"))
            assertNull("приложение обновили", Geo.downloaded(root, "8"))
            for (bad in listOf(state("../${root.name}/00ff"), state(""), state("00ff", geoip = SITE), "{", "")) {
                stateFile.writeText(bad)
                assertNull(bad, Geo.downloaded(root, "7"))
            }
            stateFile.writeText(state("00ff"))
            File(dir, "geosite.dat").writeText("sit")
            assertNull("файл обрезан", Geo.downloaded(root, "7"))
        } finally {
            root.deleteRecursively()
        }
    }

    private companion object {
        const val IP = "bb9af5d1915da1fbc132ced081325efcd2e63e4804f96890f42e9739677237a4"
        const val SITE = "fbae041b02c41ed0fd8a4efb039bc780dd6af4a1f0c420f42561ae705dda43fe"
    }
}
