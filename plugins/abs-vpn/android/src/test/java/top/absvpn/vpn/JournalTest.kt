package top.absvpn.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

/** Фильтр журнала: адреса и ключи в системный лог не попадают. Значения выдуманные. */
class JournalTest {
    @Test
    fun masksAddressesAndKeys() {
        val secrets = listOf(
            "8f6a7a4e-0d1c-4b9a-9f00-5a8b1c2d3e4f",
            "https://sub.example.com/abcDEF123456",
            "203.0.113.7",
            "2001:db8::1",
            "node1.example.com",
            "SGVsbG9Xb3JsZEhlbGxvV29ybGQ",
        )
        for (secret in secrets) {
            val line = Journal.clean("failed to dial $secret: timeout")
            assertFalse("в журнале осталось: $line", line.contains(secret))
        }
    }

    @Test
    fun keepsOrdinaryWords() {
        assertEquals("on: сервер s1a2b3", Journal.clean("on: сервер s1a2b3"))
    }

    @Test
    fun oneLineAndShort() {
        val line = Journal.clean("a\nb " + "слово ".repeat(200))
        assertFalse(line.contains('\n'))
        assertEquals(300, line.length)
    }
}
