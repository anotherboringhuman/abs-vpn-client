package top.absvpn.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Текст правил — тот, что собирает `Apps::rules` в crates/abs-core/src/apps.rs. */
class AppsTest {
    private val phone = mapOf("ru.bank" to 10_101, "org.messenger" to 10_102, "top.absvpn.client" to 10_100)

    private fun on(text: String, installed: Map<String, Int> = phone, calls: Map<String, Int> = emptyMap()) =
        AppRules.parse(text).on("top.absvpn.client", calls) { installed[it] }

    @Test
    fun noRulesMeansEverythingGoesThroughTheVpn() {
        for (text in listOf("", "\n", "except", "only", "other\nru.bank")) assertTrue(text, on(text).all)
    }

    @Test
    fun rulesKeepTheMode() {
        val except = on("except\nru.bank")
        assertEquals(Split(false, mapOf("ru.bank" to 10_101)), except)
        assertEquals("except", except.mode)
        val only = on("only\norg.messenger\nru.bank")
        assertEquals(setOf("org.messenger", "ru.bank"), only.apps.keys)
        assertEquals("only", only.mode)
    }

    /** Иначе мимо VPN пошло бы всё, а на экране было бы «Защищено». */
    @Test
    fun onlyRemovedAppsMeansEverythingGoesThroughTheVpn() {
        assertTrue(on("only\nru.gone").all)
        assertTrue(on("only\ntop.absvpn.client").all)
        assertEquals(setOf("ru.bank"), on("only\nru.gone\nru.bank").apps.keys)
    }

    @Test
    fun ownAppNeverLeavesTheVpn() {
        assertTrue(on("except\ntop.absvpn.client").all)
        assertEquals(setOf("ru.bank"), on("except\ntop.absvpn.client\nru.bank").apps.keys)
    }

    /**
     * Приложение поставили заново: имя то же, номер другой. Туннель меняем, только если иначе
     * кто-то пошёл бы мимо VPN: пока Android его меняет, мимо идут все.
     */
    @Test
    fun tunnelIsReplacedOnlyWhenSomeoneWouldLeak() {
        val again = phone + ("ru.bank" to 10_200)
        val gone = phone - "ru.bank"
        val only = on("only\nru.bank\norg.messenger")
        assertNotEquals(only, on("only\nru.bank\norg.messenger", again))
        assertTrue(only.leaks(on("only\nru.bank\norg.messenger", again)))
        assertFalse(only.leaks(on("only\nru.bank\norg.messenger", gone)))
        // Единственное выбранное удалили: через VPN должны идти все.
        assertTrue(on("only\nru.bank").leaks(on("only\nru.bank", gone)))
        // Поставленное заново идёт через VPN: туннель не трогаем.
        val except = on("except\nru.bank")
        assertFalse(except.leaks(on("except\nru.bank", again)))
        assertFalse(except.leaks(on("except\nru.bank", gone)))
    }

    /** Одинаковый список Android не пересчитывает: у соседних туннелей он должен отличаться. */
    @Test
    fun nextTunnelNeverRepeatsTheList() {
        val own = "top.absvpn.client"
        for (text in listOf("only\nru.bank", "except\nru.bank", "except\nru.bank\norg.messenger")) {
            val split = on(text)
            assertNotEquals(split.names(own, false), split.names(own, true))
            assertEquals(split.names(own, false).toSet(), split.names(own, true).toSet())
        }
        assertEquals(setOf(own, "ru.bank"), on("only\nru.bank").names(own, true).toSet())
        // Своё приложение не выключаем из VPN, и пустой список остаётся пустым.
        assertFalse(own in on("except\nru.bank").names(own, true))
        assertTrue(Split.ALL.names(own, true).isEmpty())
    }

    /** Звонки идут мимо VPN сами, но в счёт на экране не попадают: человек их не выбирал. */
    @Test
    fun callsAlwaysGoAroundTheVpn() {
        val own = "top.absvpn.client"
        val samsung = phone + mapOf("com.android.phone" to 1_001, "com.sec.epdg" to 1_000)
        val calls = Calls.on(phone = true, lockdown = false) { samsung[it] }
        assertEquals(setOf("com.android.phone", "com.sec.epdg"), calls.keys)
        // Ничего не выбрано, выбранное удалено, выбран банк.
        for (text in listOf("", "only\nru.gone", "except\nru.gone")) {
            val split = on(text, samsung, calls)
            assertTrue(text, split.all)
            assertFalse(text, split.only)
            assertEquals(calls.keys, split.names(own, false).toSet())
        }
        val bank = on("except\nru.bank", samsung, calls)
        assertEquals(setOf("ru.bank"), bank.apps.keys)
        assertEquals(calls.keys + "ru.bank", bank.names(own, true).toSet())
        // В «Только выбранных» они и так мимо: внутрь не затягиваем.
        assertEquals(setOf(own, "ru.bank"), on("only\nru.bank", samsung, calls).names(own, false).toSet())
    }

    /** При системной блокировке всё, что мимо VPN, остаётся без сети — и сам Android тоже. */
    @Test
    fun callsStayInsideWhenAndroidBlocksEverythingElse() {
        val installed = mapOf("com.android.phone" to 1_001)
        assertTrue(Calls.on(phone = true, lockdown = true) { installed[it] }.isEmpty())
        // Планшет без звонков.
        assertTrue(Calls.on(phone = false, lockdown = false) { installed[it] }.isEmpty())
        // Блокировку включили при работающем VPN: туннель нужен другой.
        assertFalse(on("", calls = installed).fits(on("")))
        // Выключили: ради звонков всех мимо VPN не пускаем, а новый выбор человека действует.
        assertTrue(on("").fits(on("", calls = installed)))
        assertFalse(on("").fits(on("except\nru.bank", calls = installed)))
    }

    /** На экране — сколько приложений идёт мимо VPN на самом деле. */
    @Test
    fun countForgetsAppsTheTunnelDoesNotKnow() {
        val except = on("except\nru.bank\norg.messenger")
        val again = phone + ("ru.bank" to 10_200)
        assertEquals(mapOf("org.messenger" to 10_102), except.actual { again[it] }.apps)
        assertEquals(except, except.actual { phone[it] })
        assertTrue(on("except\nru.bank").actual { null }.all)
    }
}
