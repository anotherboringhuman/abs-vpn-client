package top.absvpn.vpn

import android.Manifest
import android.app.Activity
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.net.Uri
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.provider.Settings
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.activity.result.ActivityResult
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.FileProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.security.KeyStore
import java.security.UnrecoverableKeyException
import java.util.Locale
import java.util.UUID
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

@InvokeArg
class DataArgs {
    lateinit var data: String
}

@InvokeArg
class LaunchArgs {
    /** Запуск для процесса :vpn: crates/abs-core/src/launch.rs. */
    lateinit var launch: String
}

@InvokeArg
class AppsArgs {
    /** Какие приложения идут через VPN: `Apps::rules` в crates/abs-core/src/apps.rs. */
    lateinit var rules: String
}

@InvokeArg
class WidgetArgs {
    /** `button` или `status`: Widgets.kt. */
    lateinit var kind: String
}

@InvokeArg
class IconArgs {
    /** Имена пакетов, для которых нужны значки. */
    lateinit var ids: Array<String>
}

@InvokeArg
class InstallArgs {
    /** Скачанный и проверенный APK в кэше приложения. */
    lateinit var path: String
}

@InvokeArg
class ProbeArgs {
    /** Конфиг ядра для проверки задержек: crates/abs-core/src/probe.rs. */
    lateinit var config: String
}

@InvokeArg
class WatchArgs {
    lateinit var channel: Channel
}

/**
 * Мост между Rust и Android. Команды вызывает только Rust (плагин не даёт интерфейсу прав на них).
 *
 * - Шифрование ключа и подписки ключом из Android Keystore и сведения об устройстве.
 * - Туннель: сам он живёт в процессе :vpn (AbsVpnService). Здесь — команды ему, разрешения
 *   и пересылка его состояния в Rust.
 */
@TauriPlugin
class VpnPlugin(private val activity: Activity) : Plugin(activity) {
    private val link = TunnelLink(activity.applicationContext)
    private val probes = ProbeLink(activity.applicationContext)

    /** Разрешение на уведомления просим один раз, после первого подключения. */
    private var askNotifications = false

    /** Окно с вопросом про уведомления сейчас открыто: ответ узнаем, когда вернёмся на экран. */
    private var notificationsPending = false

    init {
        link.onScreen = { onScreen() }
        link.onStatus = { on -> if (on) requestNotifications() }
    }

    /**
     * Приложение на экране. Спрашиваем у самого окна, а не запоминаем по `onResume`: плагин
     * создаётся позже, чем окно впервые появляется, и первое событие до него не доходит.
     */
    private fun onScreen(): Boolean =
        (activity as? LifecycleOwner)?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.STARTED) == true

    override fun onResume(activity: AppCompatActivity) {
        if (notificationsPending) {
            notificationsPending = false
            // Уведомление службы появилось, пока показывать его было нельзя: показываем заново.
            if (activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) {
                link.showNotification()
            }
        }
        link.cameToScreen()
        if (askNotifications) requestNotifications()
    }

    // ------------------------------------------------------------ туннель

    /**
     * Сохраняет запуск и просит службу подключиться. Ответ: `ok`, `permission` (нет разрешения
     * на VPN) или `failed`. Что получилось дальше, приходит в канал `tunnelWatch`.
     */
    @Command
    fun tunnelConnect(invoke: Invoke) {
        val result = try {
            Store.writeLaunch(activity, invoke.parseArgs(LaunchArgs::class.java).launch.toByteArray(Charsets.UTF_8))
            if (VpnService.prepare(activity) != null) {
                "permission"
            } else {
                AbsVpnService.start(activity, AbsVpnService.ACTION_CONNECT)
                "ok"
            }
        } catch (e: Exception) {
            "failed"
        }
        invoke.resolve(JSObject().put("result", result))
    }

    /** Только сохраняет запуск: его возьмут плитка и виджеты. VPN не включает. */
    @Command
    fun tunnelStage(invoke: Invoke) {
        try {
            Store.writeLaunch(activity, invoke.parseArgs(LaunchArgs::class.java).launch.toByteArray(Charsets.UTF_8))
        } catch (e: Exception) {
            return invoke.reject("launch")
        }
        Widgets.refresh(activity)
        invoke.resolve()
    }

    /** Окно Android «Добавить на главный экран» с нашим виджетом. */
    @Command
    fun pinWidget(invoke: Invoke) =
        invoke.resolve(JSObject().put("asked", Widgets.pin(activity, invoke.parseArgs(WidgetArgs::class.java).kind)))

    @Command
    fun tunnelDisconnect(invoke: Invoke) {
        link.disconnect()
        invoke.resolve()
    }

    /** Состояние туннеля — в канал, при каждом изменении, пока живо приложение. */
    @Command
    fun tunnelWatch(invoke: Invoke) {
        link.watch(invoke.parseArgs(WatchArgs::class.java).channel)
        invoke.resolve()
    }

    /** Системное окно «Разрешить VPN». Ответ приходит, когда человек его закрыл. */
    @Command
    fun tunnelGrant(invoke: Invoke) {
        val intent = try {
            VpnService.prepare(activity)
        } catch (e: Exception) {
            return invoke.resolve(JSObject().put("granted", false))
        }
        if (intent == null) return invoke.resolve(JSObject().put("granted", true))
        startActivityForResult(invoke, intent, "onVpnPermission")
    }

    @ActivityCallback
    fun onVpnPermission(invoke: Invoke, result: ActivityResult) {
        invoke.resolve(JSObject().put("granted", result.resultCode == Activity.RESULT_OK))
    }

    /** Настройки VPN: там «Постоянная VPN» и «Блокировать соединения без VPN». */
    @Command
    fun vpnSettings(invoke: Invoke) = openSettings(invoke, Settings.ACTION_VPN_SETTINGS)

    /** Настройки Wi-Fi: там Android предлагает войти в сеть, которая этого просит. */
    @Command
    fun wifiSettings(invoke: Invoke) = openSettings(invoke, Settings.ACTION_WIFI_SETTINGS)

    private fun openSettings(invoke: Invoke, action: String) {
        try {
            activity.startActivity(Intent(action))
        } catch (e: Exception) {
            try {
                activity.startActivity(Intent(Settings.ACTION_WIRELESS_SETTINGS))
            } catch (e: Exception) {
                // На этом телефоне такого экрана нет.
            }
        }
        invoke.resolve()
    }

    /** Системное окно «Разрешить работу в фоне»: снимает ограничение батареи. */
    @Command
    fun allowBackground(invoke: Invoke) {
        try {
            activity.startActivity(
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${activity.packageName}"))
            )
        } catch (e: Exception) {
            try {
                activity.startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
            } catch (e: Exception) {
                // На этом телефоне такого экрана нет.
            }
        }
        invoke.resolve()
    }

    /**
     * Открывает окно установки новой версии. Ответ: `ok`, `permission` (человек не разрешил
     * приложению ставить обновления) или `failed`. Что APK подписан тем же ключом, что и
     * приложение, проверяет сам Android. VPN после установки поднимает BootReceiver.
     */
    @Command
    fun installPackage(invoke: Invoke) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || activity.packageManager.canRequestPackageInstalls()) {
            return openInstaller(invoke)
        }
        try {
            val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${activity.packageName}"))
            startActivityForResult(invoke, intent, "onInstallPermission")
        } catch (e: Exception) {
            invoke.resolve(JSObject().put("result", "failed"))
        }
    }

    @ActivityCallback
    fun onInstallPermission(invoke: Invoke, result: ActivityResult) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || activity.packageManager.canRequestPackageInstalls()) {
            openInstaller(invoke)
        } else {
            invoke.resolve(JSObject().put("result", "permission"))
        }
    }

    private fun openInstaller(invoke: Invoke) {
        val result = try {
            val file = File(invoke.parseArgs(InstallArgs::class.java).path)
            val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", file)
            activity.startActivity(
                Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uri, "application/vnd.android.package-archive")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            )
            "ok"
        } catch (e: Exception) {
            "failed"
        }
        invoke.resolve(JSObject().put("result", result))
    }

    /** Папка геобаз, с которыми подключится VPN: по ней Rust готовит конфиг. */
    @Command
    fun geoDir(invoke: Invoke) {
        val dir = try {
            Geo.dirs(activity).first()
        } catch (e: Exception) {
            return invoke.reject("geo")
        }
        invoke.resolve(JSObject().put("dir", dir).put("cache", activity.cacheDir.path))
    }

    // ------------------------------------------------------------ приложения

    /** Сохраняет выбор приложений. Включённый VPN берёт его сразу. */
    @Command
    fun tunnelApps(invoke: Invoke) {
        try {
            Store.writeApps(activity, invoke.parseArgs(AppsArgs::class.java).rules)
        } catch (e: Exception) {
            return invoke.reject("apps")
        }
        link.appsChanged()
        invoke.resolve()
    }

    /** Приложения из меню телефона: имя пакета и название. */
    @Command
    fun installedApps(invoke: Invoke) = aside(invoke) {
        val apps = JSArray()
        for ((id, name) in AppCatalog.list(activity)) apps.put(JSObject().put("id", id).put("name", name))
        JSObject().put("apps", apps)
    }

    /** Значки: имя пакета → WebP в base64. Чего не прочитать, того в ответе нет. */
    @Command
    fun appIcons(invoke: Invoke) = aside(invoke) {
        val icons = JSObject()
        for (id in invoke.parseArgs(IconArgs::class.java).ids) {
            AppCatalog.icon(activity, id)?.let { icons.put(id, it) }
        }
        JSObject().put("icons", icons)
    }

    /** Названия и значки читаются с диска: в главном потоке окно бы замирало. */
    private fun aside(invoke: Invoke, work: () -> JSObject) {
        Thread {
            val result = try {
                work()
            } catch (e: Exception) {
                null
            }
            if (result == null) invoke.reject("apps") else invoke.resolve(result)
        }.start()
    }

    // ------------------------------------------------------------ проверка задержек

    /** Запускает ядро для проверки в процессе :probe. Ответ: `ok`, `offline`, `rejected` или `failed`. */
    @Command
    fun probeStart(invoke: Invoke) {
        val config = invoke.parseArgs(ProbeArgs::class.java).config
        activity.runOnUiThread {
            probes.start(config) { result -> invoke.resolve(JSObject().put("result", result)) }
        }
    }

    @Command
    fun probeStop(invoke: Invoke) {
        activity.runOnUiThread { probes.stop() }
        invoke.resolve()
    }

    @Command
    fun probeEnd(invoke: Invoke) {
        activity.runOnUiThread { probes.end() }
        invoke.resolve()
    }

    private fun requestNotifications() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val prefs = activity.getSharedPreferences("abs_app", Context.MODE_PRIVATE)
        if (prefs.getBoolean("notifications_asked", false)) return
        if (activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
        // Окно показывается только поверх открытого приложения: иначе спросим, когда его откроют.
        askNotifications = !onScreen()
        if (askNotifications) return
        prefs.edit().putBoolean("notifications_asked", true).apply()
        notificationsPending = true
        activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 7001)
    }

    // ------------------------------------------------------------ хранилище и устройство

    @Command
    fun seal(invoke: Invoke) = crypt(invoke, Cipher.ENCRYPT_MODE)

    @Command
    fun open(invoke: Invoke) = crypt(invoke, Cipher.DECRYPT_MODE)

    @Command
    fun deviceInfo(invoke: Invoke) {
        val result = JSObject()
        result.put("osVersion", Build.VERSION.RELEASE ?: "")
        val model = listOf(Build.MANUFACTURER, Build.MODEL)
            .filter { !it.isNullOrBlank() }
            .joinToString(" ")
        result.put("model", model)
        result.put("language", Locale.getDefault().language ?: "")
        invoke.resolve(result)
    }

    private fun crypt(invoke: Invoke, mode: Int) {
        try {
            val input = Base64.decode(invoke.parseArgs(DataArgs::class.java).data, Base64.NO_WRAP)
            val output = if (mode == Cipher.ENCRYPT_MODE) Vault.seal(input) else Vault.open(input)
            val result = JSObject()
            result.put("data", Base64.encodeToString(output, Base64.NO_WRAP))
            invoke.resolve(result)
        } catch (e: Exception) {
            // В тексте ошибки нет данных: только тип исключения. «broken» — расшифровать не выйдет
            // никогда (Rust удалит файл), «retry» — временный сбой Keystore (файл остаётся).
            val kind = if (isPermanent(e)) "broken" else "retry"
            invoke.reject("vault: $kind ${e.javaClass.simpleName}")
        }
    }

    private fun isPermanent(e: Exception): Boolean = when (e) {
        is AEADBadTagException,
        is KeyPermanentlyInvalidatedException,
        is UnrecoverableKeyException,
        is IllegalArgumentException -> true
        else -> false
    }
}

/**
 * Связь приложения со службой VPN в процессе :vpn. Служба — единственный, кто знает состояние
 * туннеля: приложение подписывается и пересылает его в Rust как есть.
 */
internal class TunnelLink(private val context: Context) {
    private var channel: Channel? = null
    private var service: Messenger? = null
    private var shown = false
    /** Выбор приложений записан, а сказать об этом службе не вышло. */
    private var appsPending = false

    /** Приложение на экране: из фона запускать службу с уведомлением нельзя. */
    var onScreen: () -> Boolean = { false }

    /** VPN не выключен (по последнему сообщению службы). */
    private var active = false

    /** Пришло состояние; `true` — VPN включён. */
    var onStatus: ((Boolean) -> Unit)? = null

    private val incoming = Messenger(Handler(Looper.getMainLooper()) { message ->
        if (message.what == AbsVpnService.MSG_STATUS) {
            val status = message.data.getString(AbsVpnService.KEY_STATUS)
            if (status != null) {
                val data = message.data
                val lockdown = if (data.containsKey(AbsVpnService.KEY_LOCKDOWN)) data.getBoolean(AbsVpnService.KEY_LOCKDOWN) else null
                val split = data.getString(AbsVpnService.KEY_SPLIT_MODE)?.let { mode ->
                    JSObject()
                        .put("mode", mode)
                        .put("count", data.getInt(AbsVpnService.KEY_SPLIT_COUNT))
                        .put("placed", data.getInt(AbsVpnService.KEY_SPLIT_PLACED))
                }
                val sites = data.getString(AbsVpnService.KEY_SITES)?.let { JSObject(it) }
                deliver(status, data.getBoolean(AbsVpnService.KEY_KILLED), lockdown, split, sites)
            }
        }
        true
    })

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            service = Messenger(binder)
            shown = false
            val hello = Message.obtain(null, AbsVpnService.MSG_WATCH)
            hello.replyTo = incoming
            try {
                service?.send(hello)
            } catch (e: Exception) {
                service = null
            }
            if (appsPending) appsChanged()
        }

        // Процесс :vpn умер: туннеля больше нет. Привязываемся заново: Android запустит службу,
        // она поднимет VPN и пришлёт своё состояние.
        override fun onServiceDisconnected(name: ComponentName) {
            service = null
            deliver(Status().toJson(), false, null, null, null)
            context.unbindService(this)
            bind()
        }
    }

    /**
     * Android отвязывается от службы VPN раньше, чем замечает смерть её процесса, и прежнюю привязку
     * приложения дальше считает рабочей (проверено на Android 16, ActiveServices.java): служба ожила,
     * а на экране так и осталось бы «Отключено». Привязки он различает по intent и помнит их
     * дольше, чем живёт приложение, поэтому номер каждый раз случайный.
     */
    private fun bind() {
        val intent = AbsVpnService.intent(context, AbsVpnService.ACTION_BIND).setData(Uri.parse("abs:${UUID.randomUUID()}"))
        context.bindService(intent, connection, Context.BIND_AUTO_CREATE)
    }

    fun watch(channel: Channel) {
        this.channel = channel
        if (service == null) bind()
    }

    fun disconnect() {
        try {
            val service = this.service
            if (service != null) service.send(Message.obtain(null, AbsVpnService.MSG_DISCONNECT))
            else context.startService(AbsVpnService.intent(context, AbsVpnService.ACTION_DISCONNECT))
        } catch (e: Exception) {
            // Службы нет: отключать нечего.
        }
    }

    /** Выбор приложений записан: работающий VPN берёт его сразу, остальные прочитают при запуске. */
    fun appsChanged() {
        val service = this.service
        appsPending = service == null
        try {
            service?.send(Message.obtain(null, AbsVpnService.MSG_APPS))
        } catch (e: Exception) {
            // Процесс :vpn умер: скажем, когда свяжемся заново.
            appsPending = true
        }
    }

    private fun deliver(status: String, killed: Boolean, lockdown: Boolean?, split: JSObject?, sites: JSObject?) {
        try {
            val update = JSObject()
            update.put("status", JSObject(status))
            update.put("killed", killed)
            if (lockdown != null) update.put("lockdown", lockdown)
            if (split != null) update.put("split", split)
            if (sites != null) update.put("sites", sites)
            channel?.send(update)
        } catch (e: Exception) {
            return
        }
        val on = status.contains("\"state\":\"on\"")
        active = !status.contains("\"state\":\"off\"")
        cameToScreen()
        onStatus?.invoke(on)
    }

    /**
     * VPN работает, а уведомления нет (службу после остановки поднял Android из фона):
     * возвращаем его, как только приложение на экране.
     */
    fun cameToScreen() {
        if (shown) return
        showNotification()
    }

    /** Просит службу показать уведомление (заново). */
    fun showNotification() {
        if (!active || !onScreen()) return
        shown = true
        try {
            AbsVpnService.start(context, AbsVpnService.ACTION_SHOW)
        } catch (e: Exception) {
            // Не страшно: туннель работает и без уведомления.
        }
    }
}

/**
 * AES-256-GCM, ключ живёт в Android Keystore и не покидает его. Формат: IV (12 байт) + шифротекст.
 * Ключ не попадает в резервную копию, поэтому после восстановления на другом телефоне
 * расшифровать файлы нельзя: приложение попросит ключ заново.
 */
object Vault {
    private const val ALIAS = "abs-vault-v1"
    private const val IV_SIZE = 12
    private const val TAG_BITS = 128

    @Synchronized
    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        return generator.generateKey()
    }

    fun seal(data: ByteArray): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        return cipher.iv + cipher.doFinal(data)
    }

    fun open(data: ByteArray): ByteArray {
        require(data.size > IV_SIZE) { "short" }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(TAG_BITS, data, 0, IV_SIZE))
        return cipher.doFinal(data, IV_SIZE, data.size - IV_SIZE)
    }
}
