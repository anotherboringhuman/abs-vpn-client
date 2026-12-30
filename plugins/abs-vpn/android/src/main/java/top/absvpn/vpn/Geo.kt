package top.absvpn.vpn

import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.net.ConnectivityManager
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.Process
import android.os.SystemClock
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest

/**
 * Скачанные геобазы (docs/core.md, «Геобазы»). Качает и проверяет их Rust (crates/abs-geo),
 * здесь — только какими пользоваться: `files/geo/state.json` пишет он же.
 */
internal object Geo {
    private const val DAY_MS = 24 * 60 * 60 * 1000L

    fun root(context: Context) = File(context.filesDir, "geo")

    /** Обновили приложение — скачанные базы больше не действуют: вшитые свежее, а ядро другое. */
    fun origin(context: Context): String = Store.installTime(context).toString()

    private fun state(root: File): JSONObject? = try {
        JSONObject(File(root, "state.json").readText())
    } catch (e: Exception) {
        null
    }

    /** Пора ли спросить о новых базах. То же, что `Store::due` в Rust: процесс зря не запускаем. */
    fun due(context: Context, nowMs: Long): Boolean = due(state(root(context))?.optLong("next_at") ?: 0, nowMs)

    fun due(nextAt: Long, nowMs: Long): Boolean = nowMs >= nextAt || nextAt - nowMs > DAY_MS

    private fun sha256(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buffer = ByteArray(64 * 1024)
            while (true) {
                val read = input.read(buffer)
                if (read < 0) break
                digest.update(buffer, 0, read)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    /** Папка скачанных баз, если они есть и целы. */
    fun downloaded(root: File, origin: String): String? = try {
        val current = state(root)?.optJSONObject("current")
        val name = current?.getString("dir").orEmpty()
        val dir = File(root, name)
        val good = current != null &&
            name.isNotEmpty() && name.all { it in '0'..'9' || it in 'a'..'f' } &&
            current.getString("origin") == origin &&
            sha256(File(dir, "geoip.dat")) == current.getString("geoip") &&
            sha256(File(dir, "geosite.dat")) == current.getString("geosite")
        if (good) dir.path else null
    } catch (e: Exception) {
        null
    }

    /** Папки баз для ядра: сначала скачанные, потом вшитые в приложение — они всегда в запасе. */
    fun dirs(context: Context): List<String> =         listOfNotNull(downloaded(root(context), origin(context)), Store.geoDir(context))
}

/** Rust из библиотеки приложения: plugins/abs-vpn/src/geo_jni.rs. Загружается в :geo, а в :vpn — только ради [upgrade]. */
internal object GeoNative {
    init {
        System.loadLibrary("abs_vpn_lib")
    }

    /**
     * Скачивает и проверяет новые базы. Ответ — JSON: `say` — строка для журнала (пусто —
     * говорить не о чем) или `dir`, `geoip`, `geosite`, `everything` — базы ждут проверки ядром.
     */
    external fun check(root: String, origin: String, bundled: String, nowMs: Long): String

    /** Готовый конфиг, подходящий к базам в папке `dir`: без правил с исчезнувшими категориями. */
    external fun fit(dir: String, config: String): String

    /** Конфиг, который готовила прошлая версия приложения, — в виде, понятном нынешнему ядру. */
    external fun upgrade(config: String): String

    /** Ядро ответило: принять новые базы или оставить прежние. Возвращает строку для журнала. */
    external fun finish(root: String, origin: String, dir: String, geoip: String, geosite: String, nowMs: Long, good: Boolean): String
}

/**
 * Обновление геобаз. Свой процесс :geo: живёт несколько секунд раз в сутки, пока включён VPN.
 *
 * - Весь процесс привязан к сети нашего VPN: мимо него ни одно соединение не пойдёт, даже если
 *   VPN выключат посреди загрузки. Имена сайтов спрашиваем сами у DNS туннеля: системный поиск
 *   без сети VPN ушёл бы в обычную. Провайдер загрузок не видит.
 * - Новые базы проверяет ядро, а в одном процессе оно может быть только одно: в :vpn — туннель.
 */
class GeoService : Service() {
    companion object {
        const val MSG_RUN = 1
        const val MSG_DONE = 2
        const val KEY_SAY = "say"
    }

    private val thread = HandlerThread("abs-geo").apply { start() }
    private val worker by lazy { Handler(thread.looper) { message -> handle(message) } }

    override fun onBind(intent: Intent): IBinder = Messenger(worker).binder

    override fun onDestroy() {
        super.onDestroy()
        Process.killProcess(Process.myPid())
    }

    private fun handle(message: Message): Boolean {
        if (message.what != MSG_RUN) return false
        val said = try {
            update()
        } catch (e: Throwable) {
            "не обновились: ${e.javaClass.simpleName}"
        }
        val reply = Message.obtain(null, MSG_DONE)
        reply.data = Bundle().apply { putString(KEY_SAY, said) }
        try {
            message.replyTo?.send(reply)
        } catch (e: Exception) {
            // Процесса :vpn уже нет: система сейчас остановит и эту службу.
        }
        return true
    }

    private fun update(): String {
        val networks = getSystemService(ConnectivityManager::class.java)
        val vpn = Uplink.ourTunnel(networks) ?: return "VPN выключен"
        if (!networks.bindProcessToNetwork(vpn)) return "к сети VPN не привязались"
        val root = Geo.root(this).path
        val origin = Geo.origin(this)
        val now = System.currentTimeMillis()
        val answer = JSONObject(GeoNative.check(root, origin, Store.geoDir(this), now))
        val dir = answer.optString("dir")
        if (dir.isEmpty()) return answer.optString("say")
        val good = accepted(dir, answer.getString("everything"))
        return GeoNative.finish(root, origin, dir, answer.getString("geoip"), answer.getString("geosite"), now, good)
    }

    /** Ядро читает все категории и принимает конфиг, с которым VPN работает сейчас. */
    private fun accepted(dir: String, everything: String): Boolean = try {
        val env = JSONObject().put("xray.location.asset", dir)
        Xray.test(JSONObject(everything).put("env", env).toString())
        Store.readLaunch(this)?.let { Xray.test(GeoNative.fit(dir, Launch.ready(it.config, "0", dir, emptyMap()))) }
        true
    } catch (e: Xray.Failure) {
        false
    }
}

/** Связь процесса :vpn с :geo. Методы вызываются из главного потока. */
internal class GeoLink(private val context: Context) {
    companion object {
        /** Не чаще: сбой в :geo не должен запускать его раз за разом. */
        private const val PAUSE_MS = 60 * 60 * 1000L

        /** Ещё рано: когда посмотреть снова. */
        private const val LOOK_MS = 5 * 60 * 1000L
        private const val TIMEOUT_MS = 10 * 60 * 1000L
    }

    private val main = Handler(Looper.getMainLooper())
    private var bound = false
    private var nextAt = 0L
    private val timeout = Runnable { end() }

    private val incoming = Messenger(Handler(Looper.getMainLooper()) { message ->
        if (message.what == GeoService.MSG_DONE) {
            val said = message.data.getString(GeoService.KEY_SAY).orEmpty()
            if (said.isNotEmpty()) Journal.write("геобазы: $said")
            end()
        }
        true
    })

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val message = Message.obtain(null, GeoService.MSG_RUN)
            message.replyTo = incoming
            try {
                Messenger(binder).send(message)
            } catch (e: Exception) {
                end()
            }
        }

        // Процесс упал: система подняла бы его снова, нам это не нужно.
        override fun onServiceDisconnected(name: ComponentName) = end()
    }

    /** Вызывается, пока VPN работает: раз в сутки спрашивает о новых базах. */
    fun tick() {
        val now = SystemClock.elapsedRealtime()
        if (bound || now < nextAt) return
        if (!Geo.due(context, System.currentTimeMillis())) {
            nextAt = now + LOOK_MS
            return
        }
        nextAt = now + PAUSE_MS
        bound = context.bindService(Intent(context, GeoService::class.java), connection, Context.BIND_AUTO_CREATE)
        if (bound) main.postDelayed(timeout, TIMEOUT_MS)
    }

    /** VPN выключен или проверка закончена: процесс :geo больше не нужен. */
    fun end() {
        main.removeCallbacks(timeout)
        if (bound) context.unbindService(connection)
        bound = false
    }
}
