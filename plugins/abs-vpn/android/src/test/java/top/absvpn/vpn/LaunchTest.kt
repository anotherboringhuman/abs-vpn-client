package top.absvpn.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Метки ставит crates/abs-core/src/launch.rs и split.rs. */
class LaunchTest {
    private val config = """{"env":{"xray.tun.fd":"__ABS_TUN_FD__","xray.location.asset":"__ABS_ASSETS__"},""" +
        """"process":["__ABS_UID_org.my__app__","__ABS_UID_ru.gone__"],"again":["__ABS_UID_org.my__app__"]}"""

    @Test
    fun marksBecomeRealValues() {
        val ready = Launch.ready(config, "42", "/data/core", mapOf("org.my__app" to 10_101))
        assertTrue(ready, ready.contains(""""xray.tun.fd":"42""""))
        assertFalse(ready, ready.contains("__ABS_ASSETS__"))
        assertTrue(ready, ready.contains(""""process":["10101","__ABS_UID_ru.gone__"]"""))
        assertTrue(ready, ready.contains(""""again":["10101"]"""))
    }

    @Test
    fun placedAppsAreReadFromTheConfig() {
        val labels = Labels("on", "connecting", "off", "disconnect", "channel", null, null)
        val launch = Launch("best", config, emptyList(), labels)
        assertEquals(listOf("org.my__app", "ru.gone"), launch.placedApps)
        assertEquals(emptyList<String>(), Launch("best", "{}", emptyList(), labels).placedApps)
    }
}
