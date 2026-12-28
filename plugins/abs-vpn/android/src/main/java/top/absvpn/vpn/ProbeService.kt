package top.absvpn.vpn

import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.VpnService
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.Process

/**
 * Ядро для проверки задержек. Живёт в своём процессе :probe: в одном процессе может работать
 * только одно ядро, а туннель занимает :vpn (docs/architecture.md, «Android»).
 *
 * В конфиге только проверяемые серверы и вход на 127.0.0.1 с паролем
 * (crates/abs-core/src/probe.rs). Сам замер делает приложение. Процесс живёт, пока приложение
 * держит с ним связь: проверили список — процесса и его памяти больше нет.
 */
class ProbeService : Service() {
    companion object {
        const val MSG_START = 1
        const val MSG_STOP = 2
        const val MSG_RESULT = 3
        const val KEY_CONFIG = "config"
        const val KEY_RESULT = "result"
    }

    private val thread = HandlerThread("abs-probe").apply { start() }
    private val worker by lazy { Handler(thread.looper) { message -> handle(message) } }
    private var ready = false

    override fun onBind(intent: Intent): IBinder = Messenger(worker).binder

    override fun onDestroy() {
        super.onDestroy()
        // Приложение отпустило службу или закрылось: ядро останавливается вместе с процессом.
        Process.killProcess(Process.myPid())
    }

    private fun handle(message: Message): Boolean {
        when (message.what) {
            MSG_START -> {
                val reply = Message.obtain(null, MSG_RESULT, message.arg1, 0)
                reply.data = Bundle().apply {
                    putString(KEY_RESULT, start(message.data.getString(KEY_CONFIG).orEmpty()))
                }
                try {
                    message.replyTo?.send(reply)
                } catch (e: Exception) {
                    // Приложения уже нет: система сейчас остановит и службу.
                }
            }
            MSG_STOP -> stop()
        }
        return true
    }

    private fun stop() {
        try {
            Xray.stop()
        } catch (e: Xray.Failure) {
            // Ядро и так не работало.
        }
        Xray.resetDns()
    }

    /**
     * Соединения проверки идут мимо туннеля, как и соединения самого ядра VPN: `protect`
     * действует для всего приложения, а не только для процесса :vpn. Отказ — не беда, если нашего
     * туннеля нет: человек ещё не разрешал нам VPN или включил VPN другого приложения.
     */
    private val vpn = VpnService()
    private val networks by lazy { getSystemService(ConnectivityManager::class.java) }

    private fun protect(fd: Int): Boolean = vpn.protect(fd) || !Uplink.ourTunnelIsUp(networks)

    /** DNS для адресов серверов. Включён чужой VPN — его DNS: до DNS настоящей сети не достучаться. */
    private fun dns(uplink: Uplink): String {
        val active = networks.activeNetwork ?: return uplink.dns
        val vpn = networks.getNetworkCapabilities(active)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
        return if (vpn && !Uplink.ourTunnelIsUp(networks)) Uplink.dnsOf(networks, active) else uplink.dns
    }

    /** `ok`, `offline` (нет сети), `rejected` (ядро не приняло какой-то из серверов) или `failed`. */
    private fun start(config: String): String {
        stop()
        val uplink = Uplink.pick(networks) ?: return "offline"
        return try {
            if (!ready) {
                Xray.protectWith(::protect)
                ready = true
            }
            Xray.setDns(::protect, dns(uplink))
            try {
                Xray.test(config)
            } catch (e: Xray.Failure) {
                stop()
                return "rejected"
            }
            Xray.run(config)
            "ok"
        } catch (e: Xray.Failure) {
            stop()
            "failed"
        }
    }
}

/** Связь приложения с процессом :probe. Методы вызываются из главного потока. */
internal class ProbeLink(private val context: Context) {
    private var service: Messenger? = null
    private var bound = false
    private var turn = 0

    /** Ждёт ответа на запуск; `null` — ничего не ждём. */
    private var waiting: ((String) -> Unit)? = null
    private var config: String? = null
    private val main = Handler(Looper.getMainLooper())
    private val timeout = Runnable { finish("failed") }

    private val incoming = Messenger(Handler(Looper.getMainLooper()) { message ->
        if (message.what == ProbeService.MSG_RESULT && message.arg1 == turn) {
            finish(message.data.getString(ProbeService.KEY_RESULT) ?: "failed")
        }
        true
    })

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            service = Messenger(binder)
            send()
        }

        override fun onServiceDisconnected(name: ComponentName) {
            service = null
            finish("failed")
        }
    }

    private fun finish(result: String) {
        main.removeCallbacks(timeout)
        config = null
        val waiting = this.waiting ?: return
        this.waiting = null
        waiting(result)
    }

    private fun send() {
        val service = this.service ?: return
        val config = this.config ?: return
        this.config = null
        val message = Message.obtain(null, ProbeService.MSG_START, turn, 0)
        message.replyTo = incoming
        message.data = Bundle().apply { putString(ProbeService.KEY_CONFIG, config) }
        try {
            service.send(message)
        } catch (e: Exception) {
            finish("failed")
        }
    }

    fun start(config: String, onResult: (String) -> Unit) {
        finish("failed")
        turn += 1
        waiting = onResult
        this.config = config
        main.postDelayed(timeout, 15_000)
        if (!bound) {
            bound = context.bindService(Intent(context, ProbeService::class.java), connection, Context.BIND_AUTO_CREATE)
            if (!bound) finish("failed")
        } else {
            send()
        }
    }

    fun stop() {
        try {
            service?.send(Message.obtain(null, ProbeService.MSG_STOP))
        } catch (e: Exception) {
            // Процесса уже нет.
        }
    }

    /** Проверка закончена: процесс :probe больше не нужен. */
    fun end() {
        finish("failed")
        if (bound) context.unbindService(connection)
        bound = false
        service = null
    }
}
