package top.absvpn.vpn

import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RaceTest {
    /** Первый сайт не открывается: засчитывается второй, сразу после паузы. */
    @Test
    fun secondSiteIsEnough() {
        val turns = Turns(listOf("a", "b"))
        val race = Race(again = 1_000, pause = 200, life = 5_000, limit = 4) { turns.next() == "b" }
        assertFalse(race.step(0, 2_000))
        assertTrue(race.step(200, 2_000))
    }

    /** Запуск от прошлой версии: сайт один. */
    @Test
    fun sitesTakeTurns() {
        val two = Turns(listOf("a", "b"))
        assertEquals(listOf("a", "b", "a"), List(3) { two.next() })
        val one = Turns(listOf("a"))
        assertEquals(listOf("a", "a"), List(2) { one.next() })
    }

    /** Первый запрос застрял: следующий его не ждёт. */
    @Test
    fun stuckRequestDoesNotDelayTheNextOne() {
        val stuck = CountDownLatch(1)
        val count = AtomicInteger()
        val race = Race(again = 1_000, pause = 200, life = 5_000, limit = 4) {
            if (count.incrementAndGet() == 1) stuck.await()
            true
        }
        try {
            assertFalse(race.step(0, 20))
            assertFalse("ещё рано", race.step(900, 20))
            assertEquals(1, count.get())
            assertTrue(race.step(1_000, 2_000))
            assertEquals(2, count.get())
        } finally {
            stuck.countDown()
        }
    }

    @Test
    fun refusalIsRepeatedAfterAPause() {
        val count = AtomicInteger()
        val race = Race(again = 1_000, pause = 200, life = 5_000, limit = 4) { count.incrementAndGet() == 2 }
        assertFalse(race.step(0, 2_000))
        assertFalse("без паузы не повторяем", race.step(100, 20))
        assertEquals(1, count.get())
        assertTrue(race.step(200, 2_000))
    }

    /** Сервер молчит: запросов не больше четырёх, забытые освобождают место. */
    @Test
    fun silentServerIsNotFlooded() {
        val stuck = CountDownLatch(1)
        val count = AtomicInteger()
        val race = Race(again = 100, pause = 100, life = 5_000, limit = 4) {
            count.incrementAndGet()
            stuck.await()
            true
        }
        try {
            for (now in 0L..4_900L step 100) assertFalse(race.step(now, 1))
            Thread.sleep(100)
            assertEquals(4, count.get())
            assertFalse(race.step(5_000, 1))
            Thread.sleep(100)
            assertEquals(5, count.get())
        } finally {
            stuck.countDown()
        }
    }

    @Test
    fun brokenRequestIsARefusal() {
        val race = Race(again = 1_000, pause = 200, life = 5_000, limit = 4) { throw IllegalStateException() }
        assertFalse(race.step(0, 2_000))
    }
}
