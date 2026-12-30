package top.absvpn.vpn

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.VpnService
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.ParcelFileDescriptor
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock
import android.system.OsConstants
import android.provider.Settings

import java.net.HttpURLConnection
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetSocketAddress
import java.net.URL
import java.util.concurrent.atomic.AtomicInteger

/** Состояние туннеля для плитки: она живёт в том же процессе :vpn. */
internal object Live {
    @Volatile var status = Status()

    /** Вызывается в главном потоке после каждого изменения. */
    @Volatile var onChange: (() -> Unit)? = null
}

/** Настоящая сеть под туннелем и её DNS-сервер (`IP:порт`) для ядра. */
internal class Uplink(val network: Network, val dns: String, val portal: Boolean) {
    fun same(other: Uplink?) =
        other != null && network == other.network && dns == other.dns && portal == other.portal

    companion object {
        /**
         * Сеть, через которую сейчас идёт интернет мимо VPN. Изнутри VPN-приложения система
         * отвечает на вопрос «какая сеть основная» самим VPN, поэтому выбираем так же, как она:
         * сначала сеть с проверенным интернетом, потом безлимитная, потом не мобильная.
         */
        fun pick(cm: ConnectivityManager): Uplink? {
            var best: Network? = null
            var bestScore = -1
            @Suppress("DEPRECATION")
            for (network in cm.allNetworks) {
                val caps = cm.getNetworkCapabilities(network) ?: continue
                if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) ||
                    !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) ||
                    caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                ) continue
                var score = 0
                if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) score += 4
                if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)) score += 2
                if (!caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) score += 1
                if (score > bestScore) {
                    best = network
                    bestScore = score
                }
            }
            val network = best ?: return null
            return Uplink(network, dnsOf(cm, network), asksToSignIn(cm, network))
        }

        /** Android заметил, что сеть просит войти на своей странице (Wi-Fi в кафе, гостинице). */
        private fun asksToSignIn(cm: ConnectivityManager, network: Network): Boolean {
            val caps = cm.getNetworkCapabilities(network) ?: return false
            return caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL) &&
                !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
        }

        /** DNS сети в виде `IP:порт`. */
        fun dnsOf(cm: ConnectivityManager, network: Network): String {
            val servers = cm.getLinkProperties(network)?.dnsServers.orEmpty()
            return when (val address = servers.firstOrNull { it is Inet4Address } ?: servers.firstOrNull()) {
                null -> "1.1.1.1:53"
                is Inet6Address -> "[${address.hostAddress}]:53"
                else -> "${address.hostAddress}:53"
            }
        }

        /**
         * Поднят ли сейчас наш туннель. Узнаём по его адресу: `VpnService.prepare` для вопроса
         * не годится — если VPN включён в другом приложении, он его отключает.
         */
        fun ourTunnelIsUp(cm: ConnectivityManager): Boolean = ourTunnel(cm) != null

        /** Работает VPN другого приложения. `own` — сеть нашего туннеля: система убирает её не сразу. */
        fun foreignVpnIsUp(cm: ConnectivityManager, own: Network?): Boolean {
            @Suppress("DEPRECATION")
            return cm.allNetworks.any { network ->
                network != own &&
                    cm.getNetworkCapabilities(network)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
            }
        }

        /** Сеть нашего туннеля. */
        fun ourTunnel(cm: ConnectivityManager): Network? {
            @Suppress("DEPRECATION")
            return cm.allNetworks.firstOrNull { network ->
                cm.getLinkProperties(network)?.linkAddresses.orEmpty()
                    .any { it.address.hostAddress == AbsVpnService.TUN_ADDRESS }
            }
        }
    }
}

/**
 * Туннель. Работает в процессе :vpn и не зависит от интерфейса: всё для запуска читает с диска
 * (docs/architecture.md, «Android»; docs/core.md, «Туннель на Android»).
 *
 * - Команды приходят в главный поток, туннелем занимается один рабочий поток: ядро в процессе одно.
 * - Каждая команда «подключить» и «отключить» увеличивает `generation`. Работа, начатая раньше,
 *   видит это и бросает начатое: «Отмена» не ждёт, пока закончится проверка сервера.
 * - TUN закрывается, только когда VPN выключил человек, система отозвала разрешение или
 *   подключиться не удалось (человек при этом видит ошибку). После «Защищено» — при смене сети,
 *   падении ядра, пропавшем сервере — TUN остаётся, а попытки не кончаются: трафик не идёт мимо.
 */
class AbsVpnService : VpnService() {
    companion object {
        const val ACTION_CONNECT = "top.absvpn.vpn.CONNECT"
        const val ACTION_DISCONNECT = "top.absvpn.vpn.DISCONNECT"

        /** Поднять VPN, если он был включён: после перезагрузки или обновления приложения. */
        const val ACTION_RESTORE = "top.absvpn.vpn.RESTORE"

        /** Вернуть уведомление, если VPN работает без него. */
        const val ACTION_SHOW = "top.absvpn.vpn.SHOW"
        const val ACTION_BIND = "top.absvpn.vpn.BIND"

        const val MSG_WATCH = 1
        const val MSG_STATUS = 2
        const val MSG_DISCONNECT = 3

        /** Выбор приложений, сайтов или локаций поменялся: он уже записан, поставить его на туннель. */
        const val MSG_APPS = 4
        const val KEY_STATUS = "status"
        const val KEY_KILLED = "killed"

        /** Включено «Блокировать соединения без VPN». Нет ключа — узнать сейчас нельзя. */
        const val KEY_LOCKDOWN = "lockdown"

        /** Выбраны приложения: режим и сколько их. Нет ключей — через VPN идут все. */
        const val KEY_SPLIT_MODE = "split_mode"
        const val KEY_SPLIT_COUNT = "split_count"

        /** Сколько из них идёт через свою локацию. */
        const val KEY_SPLIT_PLACED = "split_placed"

        /** Выбраны сайты: `{"mode":…,"count":…,"placed":…}`. */
        const val KEY_SITES = "sites"

        private const val CHANNEL = "vpn"
        private const val NOTIFICATION_ID = 1
        private const val PROBE_TOTAL_MS = 20_000L

        /** Сеть просит войти: одна попытка. Чаще всего она не пройдёт, но Android мог и ошибиться. */
        private const val PROBE_PORTAL_MS = 6_000L
        private const val PROBE_TRY_MS = 5_000L
        private const val PROBE_POLL_MS = 50L

        /** Запрос через туннель молчит столько — отправляем ещё один, не дожидаясь прежнего. */
        private const val PROBE_AGAIN_MS = 1_000L
        private const val PROBE_PAUSE_MS = 200L
        private const val PROBE_LIMIT = 4
        private const val WATCH_MS = 3_000L

        /** То же, что `ANDROID_TUN_DNS` в `crates/abs-core/src/prepare.rs`. */
        internal const val TUN_ADDRESS = "172.19.0.1"
        private const val TUN_DNS = "172.19.0.2"

        /** Служба создана в этом процессе. После остановки процесса системой — снова `false`. */
        @Volatile var alive = false
            private set

        fun intent(context: Context, action: String): Intent =
            Intent(context, AbsVpnService::class.java).setAction(action)

        /** Запуск службы с уведомлением: на Android 8+ иначе система её остановит. */
        fun start(context: Context, action: String) {
            val intent = intent(context, action)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) context.startForegroundService(intent)
            else context.startService(intent)
        }
    }

    private val machine = Machine()
    private val generation = AtomicInteger()
    private val main = Handler(Looper.getMainLooper())
    private lateinit var thread: HandlerThread
    private lateinit var worker: Handler
    private lateinit var connectivity: ConnectivityManager
    private lateinit var notifications: NotificationManager
    private val messenger = Messenger(Handler(Looper.getMainLooper()) { message ->
        onMessage(message)
        true
    })

    // Главный поток.
    private val clients = ArrayList<Messenger>()
    private var lastStartId = -1
    private var foreground = false
    /** Человек (или система от его имени) хочет, чтобы VPN работал. */
    private var wanted = false
    private var restoreChecked = false
    /** Систему уже ловили на остановке VPN, а просьбу про батарею ещё не показали. */
    private var killed = false

    /** Обновление геобаз, пока VPN работает. */
    private val geo by lazy { GeoLink(this) }
    private var labels: Labels? = null
    /** «Блокировать соединения без VPN»: система отвечает, только пока VPN работает. */
    private var lockdown: Boolean? = null

    // Рабочий поток.
    private var tun: ParcelFileDescriptor? = null
    /** Какие приложения идут через VPN: выбор человека. */
    private var rules = AppRules.ALL
    /** Что из него стоит на открытом TUN. Меняет рабочий поток, читают оба. */
    @Volatile private var split = Split.ALL
    /** На открытом TUN — прошлый выбор: его нужно создать заново. */
    private var outdated = false
    /** Как записан список у последнего туннеля: см. [Split.names]. */
    private var twice = false
    private var launch: Launch? = null
    /** Номера приложений со своей локацией, с которыми запущено ядро. */
    private var uids: Map<String, Int> = emptyMap()
    /** Ядро работает с сайтами и локациями из запуска. Читают оба потока. */
    @Volatile private var chosen: Launch? = null
    /** Сколько приложений из `uids` есть на телефоне. */
    @Volatile private var placed = 0
    private var uplink: Uplink? = null
    /** Сколько проверок подряд ядро не отвечает «работаю». */
    private var deadChecks = 0
    /** Сети нет: ждём, пока появится. */
    private var waiting = false
    /** Подключение, которое ждёт появления сети или входа в неё (`generation`), или -1. */
    private var awaiting = -1
    /** Оно началось само, а не по нажатию. */
    private var awaitingPatient = false
    /** Номер текущего восстановления: новое отменяет повторы старого. */
    private var recovery = 0
    private var watchId = 0

    private val networkCheck = Runnable { onNetworkChanged() }
    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = networkChanged()
        override fun onLost(network: Network) = networkChanged()
        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) = networkChanged()
        override fun onLinkPropertiesChanged(network: Network, props: LinkProperties) = networkChanged()
    }

    private val appsReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            worker.post { onAppsChanged(chosen = false) }
        }
    }

    // ------------------------------------------------------------ жизнь службы

    override fun onCreate() {
        super.onCreate()
        alive = true
        thread = HandlerThread("abs-vpn").apply { start() }
        worker = Handler(thread.looper)
        connectivity = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        notifications = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        labels = Store.labels(Store.prefs(this))
        if (Store.killedBySystem(this)) {
            Journal.write("VPN был включён, но процесс остановила система")
            val power = getSystemService(Context.POWER_SERVICE) as PowerManager
            killed = !Store.hintShown(this) && !power.isIgnoringBatteryOptimizations(packageName)
        }
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        try {
            connectivity.registerNetworkCallback(request, networkCallback)
        } catch (e: Exception) {
            Journal.write("за сетью следить не получится: ${e.javaClass.simpleName}")
        }
        val installs = IntentFilter(Intent.ACTION_PACKAGE_ADDED)
        installs.addAction(Intent.ACTION_PACKAGE_FULLY_REMOVED)
        installs.addDataScheme("package")
        registerReceiver(appsReceiver, installs)
    }

    override fun onBind(intent: Intent): IBinder? =
        if (intent.action == ACTION_BIND) messenger.binder else super.onBind(intent)

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStartId = startId
        when (intent?.action) {
            ACTION_DISCONNECT -> disconnect()
            ACTION_CONNECT -> {
                goForeground()
                connect()
            }
            // «Постоянная VPN»: включить VPN просит сам Android, обычно сразу после загрузки.
            SERVICE_INTERFACE -> {
                goForeground()
                if (!wanted) connect(patient = true)
            }
            ACTION_SHOW -> {
                goForeground()
                if (!wanted) stopIdle(startId)
            }
            // ACTION_RESTORE или перезапуск службы системой после остановки (intent == null).
            else -> {
                goForeground()
                restore(started = true)
                if (!wanted) stopIdle(startId)
            }
        }
        return START_STICKY
    }

    /** Человек выключил VPN в настройках Android или включил другой VPN. Приходит не в главном потоке. */
    override fun onRevoke() {
        main.post {
            Journal.write("Android отозвал VPN")
            // Ждём, только если приложение открыто: иначе показать ответ некому.
            disconnect(revoked = clients.isNotEmpty())
        }
    }

    /**
     * Наш туннель уже закрыт. Появился другой VPN — его и включили; за три секунды не появился —
     * человек выключил наш в настройках Android. Рабочий поток, новая команда ожидание прерывает.
     */
    private fun takenByOther(gen: Int, own: Network?): Boolean {
        repeat(15) {
            if (stale(gen)) return false
            if (Uplink.foreignVpnIsUp(connectivity, own)) return true
            Thread.sleep(200)
        }
        return false
    }

    override fun onDestroy() {
        alive = false
        geo.end()
        generation.incrementAndGet()
        try {
            connectivity.unregisterNetworkCallback(networkCallback)
        } catch (e: Exception) {
            // Не регистрировали.
        }
        unregisterReceiver(appsReceiver)
        // Отметку «VPN был включён» не трогаем: если службу убирает система, VPN поднимется заново.
        worker.post {
            stopCore()
            closeTun()
        }
        thread.quitSafely()
        // VPN уже выключен — виджет это показывает, вместе с ошибкой, если она была.
        val stopped = Live.status.state != TunnelState.OFF
        Live.status = Status()
        Live.onChange?.invoke()
        if (stopped) Widgets.update(this, labels)
        super.onDestroy()
    }

    // ------------------------------------------------------------ команды (главный поток)

    private fun onMessage(message: Message) {
        when (message.what) {
            MSG_WATCH -> {
                val client = message.replyTo ?: return
                clients.add(client)
                // Если VPN сейчас поднимется заново, «выключено» не шлём: приложение решило бы,
                // что подключаться нужно ему.
                if (!restore(started = false)) send(client)
            }
            MSG_DISCONNECT -> disconnect()
            MSG_APPS -> worker.post { onAppsChanged(chosen = true) }
        }
    }

    /**
     * `patient` — VPN поднимается сам (после перезагрузки, остановки системой, «Постоянная VPN»):
     * сети в этот момент может ещё не быть, поэтому ждём её и повторяем попытки, а не сдаёмся
     * с ошибкой, которую некому показать. Когда подключает человек, ошибка нужна сразу.
     */
    private fun connect(patient: Boolean = false) {
        val gen = generation.incrementAndGet()
        wanted = true
        worker.post { doConnect(gen, patient) }
    }

    private fun disconnect(revoked: Boolean = false) {
        val own = if (revoked) Uplink.ourTunnel(connectivity) else null
        val gen = generation.incrementAndGet()
        wanted = false
        // Сразу, а не когда освободится рабочий поток: иначе свежий процесс, который создали ради
        // «Отключить», успел бы решить, что VPN был включён, и поднять его обратно.
        restoreChecked = true
        Store.markOff(this)
        val startId = lastStartId
        // Процесс остановила система, и VPN уже не работал: на виджете могло остаться «Подключено».
        if (!emit(Event.Disconnect)) Widgets.update(this, labels)
        worker.post {
            teardown()
            main.post { if (generation.get() == gen) stopIdle(startId) }
            if (revoked && takenByOther(gen, own)) emit(Event.Taken, gen)
        }
    }

    /**
     * VPN был включён, когда процесс остановили (система, перезагрузка, обновление): поднимаем
     * заново. Один раз за жизнь процесса.
     */
    private fun restore(started: Boolean): Boolean {
        if (restoreChecked) return false
        restoreChecked = true
        if (wanted || !Store.wasOn(this)) return false
        val possible = prepare(this) == null && Store.hasLaunch(this)
        if (!possible || !Store.allowRestore(this, System.currentTimeMillis())) {
            Journal.write(
                if (possible) "VPN поднимался слишком часто подряд: больше не пробуем"
                else "VPN был включён, но поднять его нельзя: нет разрешения или сохранённого подключения",
            )
            Store.markOff(this)
            BootReceiver.unwatch(this)
            return false
        }
        Journal.write("VPN был включён: поднимаем заново")
        if (!started) {
            // Службу только открыло приложение: запускаем её по-настоящему, с уведомлением.
            try {
                start(this, ACTION_SHOW)
            } catch (e: Exception) {
                // Из фона запуск с уведомлением запрещён: работаем без него.
            }
        }
        connect(patient = true)
        return true
    }

    private fun stopIdle(startId: Int) {
        if (foreground) {
            @Suppress("DEPRECATION")
            stopForeground(true)
            foreground = false
        }
        stopSelf(startId)
    }

    // ------------------------------------------------------------ состояние и уведомление

    private fun stale(gen: Int) = generation.get() != gen

    /** Применяет событие; с `gen` — только если с тех пор не пришла новая команда. */
    private fun emit(event: Event, gen: Int? = null): Boolean {
        synchronized(machine) {
            if (gen != null && stale(gen)) return false
            if (!machine.apply(event)) return false
            Live.status = machine.status
        }
        val status = Live.status
        if (status.state == TunnelState.OFF) {
            Journal.write(if (status.error == null) "отключено" else "отключено: ${status.error.wire}")
        } else {
            Journal.write("${status.state.wire}: сервер ${status.server ?: "?"}")
        }
        main.post { publish() }
        return true
    }

    private fun publish() {
        val status = Live.status
        if (status.state == TunnelState.OFF) geo.end()
        lockdown = readLockdown()
        clients.toList().forEach { send(it) }
        if (foreground && status.state != TunnelState.OFF) {
            try {
                notifications.notify(NOTIFICATION_ID, notification(status.state))
            } catch (e: Exception) {
                // Уведомления запрещены: VPN работает и без них.
            }
        }
        Live.onChange?.invoke()
        Widgets.update(this, labels)
    }

    private fun readLockdown(): Boolean? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && Live.status.state == TunnelState.ON) isLockdownEnabled else null

    /** Настройку меняют и при включённом VPN: приложение должно узнать об этом до его выключения. */
    private fun checkLockdown() {
        val now = readLockdown() ?: return
        if (now != lockdown) publish()
    }

    private fun send(client: Messenger) {
        val message = Message.obtain(null, MSG_STATUS)
        message.data = Bundle().apply {
            putString(KEY_STATUS, Live.status.toJson())
            putBoolean(KEY_KILLED, killed)
            lockdown?.let { putBoolean(KEY_LOCKDOWN, it) }
            val split = this@AbsVpnService.split
            val placed = this@AbsVpnService.placed
            // В «Все, кроме выбранных» приложения со своей локацией остаются внутри VPN: в правилах
            // туннеля их нет, а в выборе человека они есть.
            val count = split.apps.size + if (split.only) 0 else placed
            if (count > 0) {
                putString(KEY_SPLIT_MODE, split.mode)
                putInt(KEY_SPLIT_COUNT, count)
                putInt(KEY_SPLIT_PLACED, placed)
            }
            chosen?.sites?.let { putString(KEY_SITES, it) }
        }
        try {
            client.send(message)
            if (killed) {
                // Просьба про батарею показывается один раз: приложение её получило.
                killed = false
                Store.markHintShown(this)
            }
        } catch (e: Exception) {
            clients.remove(client)
        }
    }

    private fun goForeground() {
        try {
            val notification = notification(Live.status.state)
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            foreground = true
        } catch (e: Exception) {
            // Запуск из фона без права показать уведомление: туннель работает и так,
            // пока Android держит службу активной VPN.
            Journal.write("уведомление не показано: ${e.javaClass.simpleName}")
        }
    }

    private fun appLabel(): String = applicationInfo.loadLabel(packageManager).toString()

    private fun notification(state: TunnelState): Notification {
        val labels = this.labels
        val title = when (state) {
            TunnelState.ON -> labels?.on
            TunnelState.OFF -> labels?.off
            else -> labels?.connecting
        } ?: appLabel()
        val immutable = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(CHANNEL, labels?.channel ?: appLabel(), NotificationManager.IMPORTANCE_LOW)
            channel.setShowBadge(false)
            notifications.createNotificationChannel(channel)
            Notification.Builder(this, CHANNEL)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        builder.setSmallIcon(R.drawable.abs_mark)
            .setContentTitle(title)
            .setOngoing(true)
            .setShowWhen(false)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_SERVICE)
        // «Защищено» не про все приложения или сайты: говорим об этом и здесь.
        val split = this.split
        if (state == TunnelState.ON) {
            val apps = if (split.all) null else if (split.only) labels?.only else labels?.except
            val sites = if (chosen?.sites == null) null else labels?.sites?.ifEmpty { null }
            val text = listOfNotNull(apps, sites).joinToString(" · ")
            if (text.isNotEmpty()) {
                builder.setContentText(text).setStyle(Notification.BigTextStyle().bigText(text))
            }
        }
        packageManager.getLaunchIntentForPackage(packageName)?.let { open ->
            builder.setContentIntent(PendingIntent.getActivity(this, 0, open, immutable))
        }
        if (labels != null) {
            val stop = PendingIntent.getService(this, 1, intent(this, ACTION_DISCONNECT), immutable)
            builder.addAction(Notification.Action.Builder(null as Icon?, labels.disconnect, stop).build())
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        return builder.build()
    }

    // ------------------------------------------------------------ туннель (рабочий поток)

    /** `wait` — сети нет: ждать её, а не отвечать ошибкой. */
    private fun doConnect(gen: Int, patient: Boolean, wait: Boolean = patient) {
        if (stale(gen)) return
        awaiting = -1
        awaitingPatient = patient
        val launch = Store.readLaunch(this)
        emit(Event.Connect(launch?.server), gen)
        if (launch == null) return fail(gen, TunnelError.BROKEN, "сохранённое подключение не читается")
        this.launch = launch
        rules = Store.readApps(this)
        if (tun != null && !split.fits(wantedSplit())) outdated = true
        Store.saveLabels(Store.prefs(this), launch.labels)
        main.post {
            labels = launch.labels
            if (!stale(gen)) publish()
        }
        if (prepare(this) != null) return fail(gen, TunnelError.NO_PERMISSION, "нет разрешения на VPN")
        deadChecks = 0
        waiting = false
        val id = ++recovery
        val up = Uplink.pick(connectivity)
        if (up == null) {
            // Туннель уже стоит (человек сменил локацию): закрыть его — пустить трафик мимо VPN.
            if (!wait && tun == null) return fail(gen, TunnelError.OFFLINE, "нет сети")
            // Туннель создаём сразу: когда сеть появится, ни один запрос не успеет уйти мимо VPN.
            if ((tun != null || patient) && !openTun()) return fail(gen, TunnelError.BROKEN, "туннель не создаётся")
            Journal.write("сети пока нет: ждём")
            emit(Event.Waiting(TunnelError.OFFLINE), gen)
            awaiting = gen
            return
        }
        val hadTun = tun != null
        when (startCore(up, launch)) {
            Start.OK -> if (probe(gen, launch.probeUrls, up.portal)) return ready(gen)
            Start.REJECTED -> return fail(gen, TunnelError.SERVER_DOWN, "ядро не приняло конфиг")
            Start.BROKEN -> return fail(gen, TunnelError.BROKEN, "ядро не запустилось")
            Start.FAILED -> Unit
        }
        if (stale(gen)) return
        if (up.portal && !patient) {
            // VPN ещё не работал и ничего не защищал: не мешаем открыть страницу входа.
            Journal.write("сеть просит войти: ждём")
            stopCore()
            if (!hadTun) closeTun()
            emit(Event.Waiting(TunnelError.PORTAL), gen)
            awaiting = gen
            return
        }
        if (patient) {
            if (up.portal) emit(Event.Waiting(TunnelError.PORTAL), gen)
            // Туннель уже стоит, трафик мимо не идёт: пробуем дальше, пока не получится.
            worker.postDelayed({ recover(gen, id, 1) }, 2_000)
            return
        }
        fail(gen, TunnelError.SERVER_DOWN, "запрос через туннель не прошёл")
    }

    /** Запрос через туннель прошёл: «Защищено». */
    private fun ready(gen: Int) {
        if (!emit(Event.Ready(System.currentTimeMillis()), gen)) return
        deadChecks = 0
        Store.markOn(this)
        BootReceiver.watch(this)
        val id = ++watchId
        worker.postDelayed({ checkCore(gen, id) }, WATCH_MS)
    }

    private fun fail(gen: Int, error: TunnelError, why: String) {
        // Пришла новая команда: туннелем распоряжается уже она.
        if (stale(gen)) return
        Journal.write("не подключились: $why")
        teardown()
        if (emit(Event.Failed(error), gen)) {
            main.post {
                if (!stale(gen)) {
                    wanted = false
                    stopIdle(lastStartId)
                }
            }
        }
    }

    private fun teardown() {
        stopCore()
        closeTun()
        uplink = null
        waiting = false
        awaiting = -1
        Store.markOff(this)
        BootReceiver.unwatch(this)
    }

    private fun closeQuietly(tun: ParcelFileDescriptor?) {
        try {
            tun?.close()
        } catch (e: Exception) {
            // Уже закрыт.
        }
    }

    private fun closeTun() {
        closeQuietly(tun)
        tun = null
        split = Split.ALL
        outdated = false
    }

    private fun stopCore() {
        chosen = null
        placed = 0
        try {
            Xray.stop()
        } catch (e: Xray.Failure) {
            Journal.write("ядро остановилось с ошибкой")
        }
        try {
            Xray.resetDns()
        } catch (e: Throwable) {
            Journal.write("DNS ядра не сброшен: ${e.javaClass.simpleName}")
        }
    }

    private fun uidOf(name: String): Int? = try {
        packageManager.getApplicationInfo(name, 0).uid
    } catch (e: PackageManager.NameNotFoundException) {
        null
    }

    /** Только для того, что пришло с телефоном: чужое приложение с именем службы сюда не пройдёт. */
    private fun systemUidOf(name: String): Int? = try {
        packageManager.getApplicationInfo(name, 0).takeIf { it.flags and ApplicationInfo.FLAG_SYSTEM != 0 }?.uid
    } catch (e: PackageManager.NameNotFoundException) {
        null
    }

    /** Номера приложений, которым человек дал свою локацию. Удалённых здесь нет. */
    private fun uidsOf(launch: Launch): Map<String, Int> =
        launch.placedApps.mapNotNull { name -> uidOf(name)?.let { name to it } }.toMap()

    /** Чьё соединение пришло в туннель. Отвечает система, и только приложению, чей VPN включён. */
    private fun ownerOf(network: String, from: InetSocketAddress, to: InetSocketAddress): Int? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return null
        val protocol = if (network == "udp") OsConstants.IPPROTO_UDP else OsConstants.IPPROTO_TCP
        return connectivity.getConnectionOwnerUid(protocol, from, to).takeIf { it != Process.INVALID_UID }
    }

    /** Кто должен идти мимо VPN сейчас: выбор человека и службы звонков. */
    private fun wantedSplit(): Split {
        val phone = packageManager.hasSystemFeature(PackageManager.FEATURE_TELEPHONY)
        return rules.on(packageName, Calls.on(phone, blocksOthers(), ::systemUidOf), ::uidOf)
    }

    /**
     * Включено ли «Блокировать соединения без VPN». Пока туннеля нет, Android отвечает «нет», даже
     * если она включена (проверено на Android 16): спрашивать нужно и после его создания.
     * До Android 10 такого вопроса нет, но сама настройка читается.
     */
    private fun blocksOthers(): Boolean = try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) isLockdownEnabled
        else Settings.Secure.getInt(contentResolver, "always_on_vpn_lockdown", 0) == 1
    } catch (e: Exception) {
        false
    }

    /**
     * Службы звонков стоят мимо VPN, а блокировка включена: без сети остались и они, и сама система.
     * Их нужно вернуть в VPN. Мимо в этот миг никто не выйдет: блокировка уже действует.
     *
     * Обратного случая нет: блокировку выключили — туннель не трогаем, чтобы никто не вышел мимо
     * VPN, пока Android его меняет. Звонки пойдут напрямую со следующего включения.
     */
    private fun callsCutOff(split: Split): Boolean = split.calls.isNotEmpty() && blocksOthers()

    /**
     * Открытый TUN; его нет или на нём прошлый выбор приложений (`outdated`) — создаёт новый.
     *
     * Менять список у открытого туннеля Android не умеет. Старую сеть VPN он убирает раньше, чем
     * включает новую: на 0,2–0,4 с трафик всех приложений идёт мимо VPN (проверено на Android 16,
     * docs/core.md). Поэтому на открытый TUN новый ставим, только когда выбор поменял человек или
     * когда без этого приложение шло бы мимо VPN и дальше.
     *
     * Старый закрываем после нового. Новый не вышел — прежний остаётся как был.
     */
    private fun openTun(): Boolean {
        if (tun != null && !outdated) return true
        var now = wantedSplit()
        var fresh = establish(now, !twice) ?: return false
        twice = !twice
        if (callsCutOff(now)) {
            // Не вышло — останется первый, и сторож ядра попробует ещё раз.
            val inside = wantedSplit()
            establish(inside, !twice)?.let {
                twice = !twice
                closeQuietly(fresh)
                fresh = it
                now = inside
            }
        }
        if (tun != null) {
            // Ядро читало прежний туннель.
            stopCore()
            closeTun()
        }
        tun = fresh
        split = now
        if (!now.all) Journal.write("приложения: ${now.mode} ${now.apps.size}")
        if (!now.only) Journal.write(if (now.calls.isEmpty()) "звонки: внутри VPN" else "звонки: мимо VPN")
        return true
    }

    /**
     * Сайты или локации уже не те, с которыми работает ядро: человек поменял выбор или поставил
     * заново приложение со своей локацией — у него теперь другой номер. Туннель при этом тот же.
     */
    private fun coreOutdated(chosen: Boolean): Boolean {
        val current = launch ?: return false
        val fresh = if (chosen) Store.readLaunch(this) else null
        if (fresh != null && fresh.server == current.server && fresh.choice != current.choice) {
            launch = fresh
            Store.saveLabels(Store.prefs(this), fresh.labels)
            main.post { labels = fresh.labels }
            return true
        }
        // Удалили приложение со своей локацией — остальным переподключение ни к чему.
        val now = uidsOf(current)
        if (now.any { (name, uid) -> uids[name] != uid }) return true
        if (placed > now.size) {
            placed = now.size
            main.post { publish() }
        }
        return false
    }

    /**
     * Выбор поменял человек (`chosen`), или какое-то приложение поставили либо удалили.
     *
     * Это не новое подключение: VPN уже работал, поэтому при неудаче он не выключается с ошибкой,
     * а пробует дальше, как при смене сети. Туннеля ещё нет — выбор прочитает само подключение.
     */
    private fun onAppsChanged(chosen: Boolean) {
        if (tun == null || Live.status.state == TunnelState.OFF) return
        rules = Store.readApps(this)
        val now = wantedSplit()
        val core = coreOutdated(chosen)
        val gen = generation.get()
        val fits = split.fits(now)
        if (fits || !chosen && !outdated && !split.leaks(now)) {
            if (fits) {
                outdated = false
            } else {
                // Мимо VPN никто не идёт: туннель не трогаем, а на экране — сколько приложений без VPN
                // на самом деле. Поставленное заново до следующего включения VPN идёт через него.
                split = split.actual(::uidOf)
                main.post { publish() }
            }
            if (core) {
                // Туннель остаётся на месте, поэтому мимо VPN за это время никто не выйдет.
                Journal.write("выбор сайтов или локаций изменился: перезапускаем ядро")
                emit(Event.CoreLost, gen)
                if (!waiting && awaiting != gen) recover(gen, ++recovery, 1)
            }
            return
        }
        Journal.write("выбор приложений изменился: обновляем туннель")
        outdated = true
        // Пока Android меняет туннель, «Защищено» — неправда.
        emit(Event.CoreLost, gen)
        // Сразу, даже если сети нет: появится она раньше, чем запустится ядро.
        openTun()
        // Состояние прежнее, а число приложений другое: сообщаем, не дожидаясь сервера.
        main.post { publish() }
        if (!waiting && awaiting != gen) recover(gen, ++recovery, 1)
    }

    private fun establish(split: Split, twice: Boolean): ParcelFileDescriptor? = try {
        // Только IPv4: семейство без адреса и маршрута Android для VPN блокирует сам, поэтому
        // IPv6 мимо туннеля не идёт.
        val builder = Builder()
            .setSession(appLabel())
            .setMtu(1500)
            .addAddress(TUN_ADDRESS, 30)
            .addRoute("0.0.0.0", 0)
            // Выдуманный адрес внутри туннеля: запросы на порт 53 перехватывает ядро и отвечает
            // разделом dns из подписки. Настоящий адрес (1.1.1.1) ставить нельзя: Android пробует
            // на нём шифрованный DNS (порт 853), и запросы идут в обход настроек владельца.
            .addDnsServer(TUN_DNS)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) builder.setMetered(false)
        split.names(packageName, twice).forEach {
            if (split.only) builder.addAllowedApplication(it) else builder.addDisallowedApplication(it)
        }
        packageManager.getLaunchIntentForPackage(packageName)?.let { open ->
            builder.setConfigureIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE))
        }
        builder.establish()
    } catch (e: Exception) {
        Journal.write("Android не дал создать туннель: ${e.javaClass.simpleName}")
        null
    }

    private enum class Start {
        OK,

        /** Ядро не приняло конфиг: повторять бесполезно, пока приложение не подготовит новый. */
        REJECTED,

        /** Ядро не запустилось: можно пробовать ещё. */
        FAILED,

        /** Нет туннеля или сбой, которого не ждали. */
        BROKEN,
    }

    /**
     * Останавливает ядро, если оно работало, и запускает заново на том же TUN.
     * Текст ошибок ядра в журнал не пишем: в нём бывают адреса серверов и ключи.
     */
    private fun startCore(up: Uplink, launch: Launch): Start {
        stopCore()
        if (!openTun()) return Start.BROKEN
        val tun = this.tun ?: return Start.BROKEN
        return try {
            val protect: (Int) -> Boolean = { fd -> protect(fd) }
            Xray.protectWith(protect)
            Xray.findOwnersWith(::ownerOf)
            Xray.setDns(protect, up.dns)
            uids = uidsOf(launch)
            // Со скачанными геобазами не вышло — пробуем со вшитыми: запуск мог быть подготовлен
            // для них.
            val begun = SystemClock.elapsedRealtime()
            val dirs = Geo.dirs(this)
            fun accepted(config: String): String? = dirs.firstNotNullOfOrNull { dir ->
                try {
                    Launch.ready(config, tun.fd.toString(), dir, uids).also { Xray.test(it) }
                } catch (e: Xray.Failure) {
                    null
                }
            }
            val picked = accepted(launch.config)
            // С выбором сайтов и локаций ядро не запускается — без него: через VPN пойдут все.
            val config = picked ?: launch.plain?.let {
                Journal.write("ядро не приняло сайты и локации: запускаем без них")
                accepted(it)
            }
            val checked = SystemClock.elapsedRealtime()
            if (config == null) {
                Journal.write("ядро не приняло конфиг")
                stopCore()
                return Start.REJECTED
            }
            Xray.run(config)
            if (picked != null) {
                chosen = launch
                placed = if (launch.placed > 0) uids.size else 0
            }
            Journal.write("ядро: проверка ${checked - begun} мс, запуск ${SystemClock.elapsedRealtime() - checked} мс")
            uplink = up
            Start.OK
        } catch (e: Xray.Failure) {
            Journal.write("ядро не запустилось")
            stopCore()
            Start.FAILED
        } catch (e: Exception) {
            Journal.write("ядро: ${e.javaClass.simpleName}")
            stopCore()
            Start.BROKEN
        }
    }

    // ------------------------------------------------------------ проверка через туннель

    private fun vpnNetwork(): Network? {
        @Suppress("DEPRECATION")
        return connectivity.allNetworks.firstOrNull {
            connectivity.getNetworkCapabilities(it)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
        }
    }

    /**
     * Настоящий запрос через туннель: имя разрешается DNS туннеля, ответ должен быть 204.
     * Соединение привязано к сети VPN, поэтому мимо туннеля оно пройти не может.
     *
     * Сайтов два, засчитываем любой ([Turns]). Запросы идут внахлёст ([Race]); «Отмену» замечаем
     * сразу, не дожидаясь ответа сервера.
     */
    private fun probe(gen: Int, urls: List<String>, portal: Boolean): Boolean {
        val begun = SystemClock.elapsedRealtime()
        val deadline = begun + if (portal) PROBE_PORTAL_MS else PROBE_TOTAL_MS
        val turns = Turns(urls)
        val race = Race(PROBE_AGAIN_MS, PROBE_PAUSE_MS, PROBE_TRY_MS, PROBE_LIMIT) {
            vpnNetwork()?.let { request(it, turns.next()) } ?: false
        }
        while (!stale(gen)) {
            val now = SystemClock.elapsedRealtime()
            if (now >= deadline) return false
            if (race.step(now, PROBE_POLL_MS)) {
                Journal.write("ответ через VPN за ${SystemClock.elapsedRealtime() - begun} мс")
                return !stale(gen)
            }
        }
        return false
    }

    private fun request(network: Network, url: String): Boolean {
        var connection: HttpURLConnection? = null
        return try {
            connection = network.openConnection(URL(url)) as HttpURLConnection
            connection.connectTimeout = PROBE_TRY_MS.toInt()
            connection.readTimeout = PROBE_TRY_MS.toInt()
            connection.instanceFollowRedirects = false
            connection.useCaches = false
            connection.responseCode == HttpURLConnection.HTTP_NO_CONTENT
        } catch (e: Exception) {
            false
        } finally {
            connection?.disconnect()
        }
    }

    // ------------------------------------------------------------ ядро упало

    private fun checkCore(gen: Int, id: Int) {
        if (stale(gen) || id != watchId || Live.status.state != TunnelState.ON) return
        main.post {
            checkLockdown()
            if (!stale(gen)) geo.tick()
        }
        // Блокировку включили при работающем VPN. Туннель сменился — дальше следит новое подключение.
        if (callsCutOff(split)) {
            onAppsChanged(chosen = true)
            if (stale(gen) || id != watchId || Live.status.state != TunnelState.ON) return
        }
        // Один неудачный ответ — ещё не падение: вызов мог не пройти по другой причине.
        deadChecks = if (Xray.running()) 0 else deadChecks + 1
        if (deadChecks < 2) {
            worker.postDelayed({ checkCore(gen, id) }, WATCH_MS)
            return
        }
        Journal.write("ядро остановилось само")
        recover(gen, ++recovery, 1)
    }

    // ------------------------------------------------------------ сменилась сеть

    private fun networkChanged() {
        worker.removeCallbacks(networkCheck)
        worker.postDelayed(networkCheck, 700)
    }

    private fun onNetworkChanged() {
        val gen = generation.get()
        if (awaiting == gen) {
            val up = Uplink.pick(connectivity)
            when {
                up == null -> emit(Event.Waiting(TunnelError.OFFLINE), gen)
                // В сеть ещё не вошли.
                up.portal && Live.status.error == TunnelError.PORTAL -> Unit
                else -> doConnect(gen, awaitingPatient, wait = true)
            }
            return
        }
        // «Подключение» здесь бывает только у VPN, который поднимается сам и повторяет попытки:
        // когда подключает человек, рабочий поток занят до ответа.
        if (Live.status.state == TunnelState.OFF) return
        val up = Uplink.pick(connectivity)
        if (up == null && waiting) return
        if (up != null && !waiting && up.same(uplink)) return
        Journal.write(if (up == null) "сеть пропала: ждём" else "сеть сменилась: перезапускаем ядро")
        recover(gen, ++recovery, 1)
    }

    /**
     * VPN был включён и перестал работать: сменилась сеть (Wi-Fi ↔ мобильная), упало ядро,
     * пропал сервер. Ядро перезапускается на том же TUN с DNS текущей сети. Попытки не кончаются,
     * пока человек не выключит VPN: закрыть туннель самим — значит пустить трафик мимо VPN без
     * его ведома. Паузы растут с 2 до 30 секунд; нет сети — ждём, когда появится.
     */
    private fun recover(gen: Int, id: Int, attempt: Int) {
        if (stale(gen) || id != recovery) return
        emit(Event.CoreLost, gen)
        val launch = this.launch ?: return fail(gen, TunnelError.BROKEN, "нет запуска")
        val up = Uplink.pick(connectivity)
        if (up == null) {
            waiting = true
            emit(Event.Waiting(TunnelError.OFFLINE), gen)
            return
        }
        waiting = false
        if (!up.portal) emit(Event.Waiting(null), gen)
        when (startCore(up, launch)) {
            Start.OK -> if (probe(gen, launch.probeUrls, up.portal)) return ready(gen)
            // Конфиг, который раньше работал, ядро больше не принимает (после обновления
            // приложения другие геобазы): само это не пройдёт, нужен новый запуск из приложения.
            Start.REJECTED -> return fail(gen, TunnelError.SERVER_DOWN, "ядро не приняло конфиг")
            // Туннеля нет и Android не даёт его создать: защищать нечего, повторять бессмысленно.
            Start.BROKEN -> if (tun == null) return fail(gen, TunnelError.BROKEN, "туннель не создаётся")
            Start.FAILED -> Unit
        }
        if (stale(gen) || id != recovery) return
        // Сеть просит войти. Туннель остаётся: страницу входа Android открывает мимо VPN сам.
        // Пробовать не перестаём: он мог и ошибиться, а вход заметим по смене сети.
        if (up.portal) emit(Event.Waiting(TunnelError.PORTAL), gen)
        val delay = minOf(30_000L, 2_000L shl minOf(attempt - 1, 4))
        worker.postDelayed({ recover(gen, id, attempt + 1) }, delay)
    }
}
