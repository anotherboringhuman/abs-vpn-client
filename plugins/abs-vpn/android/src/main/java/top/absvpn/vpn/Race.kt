package top.absvpn.vpn

import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/**
 * Сайты проверки по очереди, первый — главный. Один могут не открывать сервер, сеть или что-то
 * на телефоне, а VPN при этом исправен: следующий запрос идёт к другому.
 */
internal class Turns(private val urls: List<String>) {
    private val turn = AtomicInteger()

    fun next(): String = urls[Math.floorMod(turn.getAndIncrement(), urls.size)]
}

/**
 * Запросы через только что поднятый туннель идут внахлёст: один застрял — следующий
 * за это время уже прошёл. Засчитывается первый удачный.
 *
 * Каждый запрос идёт в своём потоке: поиск имени в Android не слушается таймаутов и не прерывается.
 * Запрос, который не уложился в [life], больше не ждём, но если он всё-таки ответит, ответ годится:
 * туннель тот же. На каждый запуск ядра — своя гонка.
 */
internal class Race(
    /** Запрос молчит столько — отправляем ещё один. */
    private val again: Long,
    /** Сразу отказал — следующий не раньше, чем через столько. */
    private val pause: Long,
    private val life: Long,
    private val limit: Int,
    private val request: () -> Boolean,
) {
    private val answers = LinkedBlockingQueue<Pair<Long, Boolean>>()
    /** Когда отправлены запросы, которые ещё не ответили. */
    private val waiting = ArrayList<Long>()
    private var last: Long? = null

    /** Отправляет запрос, если пора, и ждёт ответа не дольше [wait]. `true` — запрос прошёл. */
    fun step(now: Long, wait: Long): Boolean {
        waiting.removeAll { now - it >= life }
        val since = last?.let { now - it }
        val due = since == null || since >= if (waiting.isEmpty()) pause else again
        if (due && waiting.size < limit) send(now)
        val (sent, passed) = answers.poll(wait, TimeUnit.MILLISECONDS) ?: return false
        waiting.remove(sent)
        return passed
    }

    private fun send(now: Long) {
        last = now
        waiting.add(now)
        val attempt = Thread({
            val passed = try {
                request()
            } catch (e: Exception) {
                false
            }
            answers.add(now to passed)
        }, "abs-probe")
        attempt.isDaemon = true
        attempt.start()
    }
}
