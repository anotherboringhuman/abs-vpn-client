package top.absvpn.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Те же случаи, что в тестах crates/abs-core/src/state.rs. */
class MachineTest {
    private fun connect(id: String) = Event.Connect(id)

    @Test
    fun onOnlyAfterARealRequest() {
        val m = Machine()
        assertTrue(m.apply(connect("best")))
        assertEquals(TunnelState.CONNECTING, m.status.state)
        assertNull(m.status.since)
        assertTrue(m.apply(Event.Ready(1000)))
        assertEquals(TunnelState.ON, m.status.state)
        assertEquals(1000L, m.status.since)
        assertEquals("best", m.status.server)
    }

    @Test
    fun failureTurnsOffWithAnError() {
        val m = Machine()
        m.apply(connect("best"))
        assertTrue(m.apply(Event.Failed(TunnelError.SERVER_DOWN)))
        assertEquals(TunnelState.OFF, m.status.state)
        assertEquals(TunnelError.SERVER_DOWN, m.status.error)
        // «Отключить» убирает ошибку, новое подключение — тоже.
        assertTrue(m.apply(Event.Disconnect))
        assertNull(m.status.error)
        assertFalse(m.apply(Event.Disconnect))
    }

    @Test
    fun reconnectKeepsTheTimer() {
        val m = Machine()
        m.apply(connect("best"))
        m.apply(Event.Ready(1000))
        assertTrue(m.apply(Event.CoreLost))
        assertEquals(TunnelState.RECONNECTING, m.status.state)
        assertEquals(1000L, m.status.since)
        assertTrue(m.apply(Event.Ready(9000)))
        assertEquals(TunnelState.ON, m.status.state)
        assertEquals(1000L, m.status.since)
        m.apply(Event.CoreLost)
        assertTrue(m.apply(Event.Failed(TunnelError.SERVER_DOWN)))
        assertEquals(TunnelState.OFF, m.status.state)
        assertNull(m.status.since)
    }

    @Test
    fun anotherServerRestartsTheSession() {
        val m = Machine()
        m.apply(connect("best"))
        m.apply(Event.Ready(1000))
        assertTrue(m.apply(connect("s1")))
        assertEquals(TunnelState.CONNECTING, m.status.state)
        assertNull(m.status.since)
        assertEquals("s1", m.status.server)
    }

    @Test
    fun waitingShowsWhatForAndKeepsTheTimer() {
        val m = Machine()
        assertFalse(m.apply(Event.Waiting(TunnelError.OFFLINE)))
        m.apply(connect("best"))
        assertTrue(m.apply(Event.Waiting(TunnelError.OFFLINE)))
        assertFalse(m.apply(Event.Waiting(TunnelError.OFFLINE)))
        assertEquals(TunnelState.CONNECTING, m.status.state)
        assertTrue(m.status.toJson().contains("\"error\":\"offline\""))
        m.apply(Event.Ready(1000))
        assertNull(m.status.error)
        // Включённому VPN ждать нечего.
        assertFalse(m.apply(Event.Waiting(TunnelError.PORTAL)))
        m.apply(Event.CoreLost)
        assertTrue(m.apply(Event.Waiting(TunnelError.PORTAL)))
        assertTrue(m.status.toJson().contains("\"error\":\"portal\""))
        assertEquals(1000L, m.status.since)
        assertTrue(m.apply(Event.Waiting(null)))
        assertNull(m.status.error)
        assertEquals(TunnelState.RECONNECTING, m.status.state)
    }

    @Test
    fun lateEventsAreIgnored() {
        val m = Machine()
        assertFalse(m.apply(Event.Ready(1)))
        assertFalse(m.apply(Event.CoreLost))
        assertFalse(m.apply(Event.Failed(TunnelError.OFFLINE)))
        m.apply(connect("best"))
        val revision = m.status.revision
        assertFalse(m.apply(Event.CoreLost))
        assertEquals(revision, m.status.revision)
        m.apply(Event.Disconnect)
        assertFalse(m.apply(Event.Ready(1)))
        assertEquals(TunnelState.OFF, m.status.state)
    }

    @Test
    fun otherVpnIsNamedOnlyWhileOff() {
        val m = Machine()
        m.apply(connect("best"))
        m.apply(Event.Ready(1))
        // Человек успел подключиться снова: опоздавший ответ ничего не меняет.
        assertFalse(m.apply(Event.Taken))
        m.apply(Event.Disconnect)
        assertTrue(m.apply(Event.Taken))
        assertEquals(TunnelState.OFF, m.status.state)
        assertEquals(TunnelError.OTHER_VPN, m.status.error)
        m.apply(connect("best"))
        assertEquals(null, m.status.error)
    }

    @Test
    fun revisionGrowsWithEveryChange() {
        val m = Machine()
        m.apply(connect("best"))
        m.apply(Event.Ready(1))
        m.apply(Event.Disconnect)
        assertEquals(3L, m.status.revision)
    }

    @Test
    fun statusIsTheSameJsonAsInRust() {
        assertEquals(
            "{\"state\":\"off\",\"since\":null,\"server\":null,\"error\":null,\"revision\":0}",
            Status().toJson(),
        )
        val m = Machine()
        m.apply(connect("s0123456789abcdef+"))
        m.apply(Event.Ready(5))
        assertEquals(
            "{\"state\":\"on\",\"since\":5,\"server\":\"s0123456789abcdef+\",\"error\":null,\"revision\":2}",
            m.status.toJson(),
        )
        m.apply(Event.CoreLost)
        m.apply(Event.Failed(TunnelError.NO_PERMISSION))
        assertTrue(m.status.toJson().contains("\"error\":\"no_permission\""))
        // id не из списка в строку не попадает: кавычки и пути в JSON не протащить.
        val odd = Machine()
        odd.apply(connect("a\"b"))
        assertTrue(odd.status.toJson().contains("\"server\":null"))
    }
}
