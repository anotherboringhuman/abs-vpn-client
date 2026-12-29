package top.absvpn.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** Что показывает виджет и что сделает его кнопка. */
class WidgetTest {
    private fun labels(server: String? = "Германия", id: String? = null) = Labels(
        on = if (server == null) "Подключено" else "Подключено · $server",
        connecting = "Подключение",
        off = "Отключено",
        disconnect = "Отключить",
        channel = "Состояние VPN",
        except = null,
        only = null,
        server = server,
        connect = "Подключить",
        failed = "Не удалось подключиться",
        id = id,
    )

    private fun face(state: TunnelState, labels: Labels? = labels(), ready: Boolean = true, error: TunnelError? = null) =
        WidgetFace.of(Status(state = state, error = error), labels, ready)

    @Test
    fun `включён и выключен`() {
        assertEquals(
            WidgetFace(WidgetFace.Look.ON, WidgetFace.Press.DISCONNECT, "Подключено", "Германия", "Отключить"),
            face(TunnelState.ON),
        )
        assertEquals(
            WidgetFace(WidgetFace.Look.OFF, WidgetFace.Press.CONNECT, "Отключено", "Германия", "Подключить"),
            face(TunnelState.OFF),
        )
    }

    @Test
    fun `подключение и переподключение можно прервать`() {
        for (state in listOf(TunnelState.CONNECTING, TunnelState.RECONNECTING)) {
            val shown = face(state)
            assertEquals(WidgetFace.Look.BUSY, shown.look)
            assertEquals(WidgetFace.Press.DISCONNECT, shown.press)
            assertEquals("Подключение", shown.title)
        }
    }

    @Test
    fun `включить нельзя — кнопка открывает приложение`() {
        for (shown in listOf(face(TunnelState.OFF, ready = false), face(TunnelState.OFF, labels = null))) {
            assertEquals(WidgetFace.Press.OPEN, shown.press)
            assertNull(shown.detail)
        }
        // Работающий VPN выключается всегда.
        assertEquals(WidgetFace.Press.DISCONNECT, face(TunnelState.ON, labels = null, ready = false).press)
    }

    @Test
    fun `ошибка видна, и нажать можно ещё раз`() {
        val shown = face(TunnelState.OFF, error = TunnelError.SERVER_DOWN)
        assertEquals("Не удалось подключиться", shown.detail)
        assertEquals(WidgetFace.Press.CONNECT, shown.press)
        // VPN работал, и его место занял другой: «не удалось» тут ни при чём.
        assertEquals("Германия", face(TunnelState.OFF, error = TunnelError.OTHER_VPN).detail)
    }

    @Test
    fun `выбрали другой сервер — прежняя ошибка не о нём`() {
        val failed = Status(state = TunnelState.OFF, server = "s1", error = TunnelError.SERVER_DOWN)
        assertEquals("Не удалось подключиться", WidgetFace.of(failed, labels(id = "s1"), true).detail)
        assertEquals("Германия", WidgetFace.of(failed, labels(id = "s2"), true).detail)
    }

    @Test
    fun `сервера нет в надписях прошлой версии`() {
        val shown = face(TunnelState.ON, labels(server = null))
        assertEquals("Подключено", shown.title)
        assertEquals("", shown.detail)
    }
}
