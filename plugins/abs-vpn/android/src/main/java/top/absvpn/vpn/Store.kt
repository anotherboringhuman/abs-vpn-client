package top.absvpn.vpn

import android.content.Context
import android.content.SharedPreferences
import android.provider.Settings
import org.json.JSONObject
import java.io.File

/** Надписи для уведомления, плитки и виджетов: приходят из приложения (src/locales), секретов в них нет. */
internal class Labels(
    val on: String,
    val connecting: String,
    val off: String,
    val disconnect: String,
    val channel: String,
    /** Вторая строка уведомления, когда выбраны приложения. `null` — запуск от прошлой версии. */
    val except: String?,
    val only: String?,
    /** То же про выбранные сайты. */
    val sites: String? = null,
    /** Для виджетов: название сервера, «Подключить», «Не удалось подключиться». `null` — то же самое. */
    val server: String? = null,
    val connect: String? = null,
    val failed: String? = null,
    /** id сервера, для которого надписи. `null` — прочитаны из настроек, а не из запуска. */
    val id: String? = null,
)

/** Всё для запуска VPN без приложения. Собирает Rust: crates/abs-core/src/launch.rs. */
internal class Launch(
    val server: String,
    /** Готовый конфиг с метками вместо дескриптора TUN и папки геобаз. */
    val config: String,
    /** Сайты проверки: хватает ответа от любого. */
    val probeUrls: List<String>,
    val labels: Labels,
    /** Тот же сервер без сайтов и локаций, если ядро не примет `config`. `null` — их не выбирали. */
    val plain: String? = null,
    /** Сколько приложений со своей локацией и что с сайтами (`{"mode":…,"count":…,"placed":…}`). */
    val placed: Int = 0,
    val sites: String? = null,
    /** Выбор сайтов и локаций: другой — ядро надо запустить заново. */
    val choice: String = "",
) {
    companion object {
        /** Приложение со своей локацией. Ядро узнаёт его по номеру, а номер известен только здесь. */
        private val UID_MARK = Regex("\"__ABS_UID_([^\"]+)__\"")

        /** Дескриптор TUN, папка геобаз и номера приложений на своих местах. */
        fun ready(config: String, tun: String, geoDir: String, uids: Map<String, Int>): String = config
            .replace(Store.TUN_FD_MARK, "\"$tun\"")
            .replace(Store.ASSETS_MARK, JSONObject.quote(geoDir))
            // Приложения нет на телефоне: метка остаётся и ни с чем не совпадёт.
            .replace(UID_MARK) { mark -> uids[mark.groupValues[1]]?.let { "\"$it\"" } ?: mark.value }
    }

    /** Приложения со своей локацией. */
    val placedApps: List<String> by lazy { UID_MARK.findAll(config).map { it.groupValues[1] }.distinct().toList() }
}

/**
 * Что процесс :vpn хранит на диске.
 *
 * - `vpn/launch.bin` — последний запуск, зашифрован ключом из Android Keystore. Пишет приложение,
 *   читает :vpn.
 * - `vpn/apps.txt` — какие приложения идут через VPN. Отдельно от запуска: плитка и перезагрузка
 *   поднимают прошлый запуск, а выбор приложений действует нынешний. Секретов в нём нет.
 * - Настройки `abs_vpn` — только для :vpn: надписи, был ли VPN включён, показана ли просьба
 *   про батарею. Секретов в них нет.
 */
internal object Store {
    const val TUN_FD_MARK = "\"__ABS_TUN_FD__\""
    const val ASSETS_MARK = "\"__ABS_ASSETS__\""

    private const val WAS_ON = "was_on"
    private const val BOOT = "boot"
    private const val INSTALL = "install"
    private const val HINT_SHOWN = "hint_shown"
    private const val RESTORE_AT = "restore_at"
    private const val RESTORE_COUNT = "restore_count"

    private val GEO_FILES = listOf("geoip.dat", "geosite.dat")

    private fun launchFile(context: Context) = File(File(context.filesDir, "vpn"), "launch.bin")

    private fun appsFile(context: Context) = File(File(context.filesDir, "vpn"), "apps.txt")

    /** Пишет файл целиком или никак: :vpn может прочитать его в любой момент. */
    private fun replace(file: File, bytes: ByteArray) {
        file.parentFile?.mkdirs()
        val tmp = File(file.path + ".tmp")
        tmp.outputStream().use {
            it.write(bytes)
            it.fd.sync()
        }
        if (!tmp.renameTo(file)) {
            tmp.delete()
            throw IllegalStateException(file.name)
        }
    }

    /** Зашифровать и сохранить запуск. Вызывает приложение перед подключением и когда выбрали другой сервер. */
    fun writeLaunch(context: Context, json: ByteArray) = replace(launchFile(context), Vault.seal(json))

    /** Сохранить выбор приложений. Вызывает приложение при каждом его изменении. */
    fun writeApps(context: Context, rules: String) = replace(appsFile(context), rules.toByteArray(Charsets.UTF_8))

    /** Файла нет или он не читается — через VPN идут все. */
    fun readApps(context: Context): AppRules = try {
        val file = appsFile(context)
        if (file.exists()) AppRules.parse(file.readText()) else AppRules.ALL
    } catch (e: Exception) {
        Journal.write("выбор приложений не прочитался: через VPN идут все")
        AppRules.ALL
    }

    fun hasLaunch(context: Context): Boolean = launchFile(context).length() > 0

    /** `null` — запуска нет или его не расшифровать (например, до первой разблокировки экрана). */
    fun readLaunch(context: Context): Launch? = try {
        val root = launchJson(context)
        Launch(
            server = root.getString("server"),
            config = current(context, root),
            // Второго адреса нет в запуске от прошлой версии.
            probeUrls = listOf(root.getString("probeUrl"), root.optString("probeReserve")).filter { it.isNotEmpty() },
            labels = labels(root),
            plain = if (root.isNull("plain")) null else current(context, root, "plain"),
            placed = root.optInt("placed"),
            sites = root.optJSONObject("sites")?.toString(),
            choice = root.optString("choice"),
        )
    } catch (e: Exception) {
        null
    }

    private fun launchJson(context: Context) =
        JSONObject(String(Vault.open(launchFile(context).readBytes()), Charsets.UTF_8))

    private fun labels(root: JSONObject): Labels {
        val json = root.getJSONObject("labels")
        return Labels(
            on = json.getString("on"),
            connecting = json.getString("connecting"),
            off = json.getString("off"),
            disconnect = json.getString("disconnect"),
            channel = json.getString("channel"),
            except = json.optString("except").ifEmpty { null },
            only = json.optString("only").ifEmpty { null },
            sites = json.optString("sites").ifEmpty { null },
            server = json.optString("server").ifEmpty { null },
            connect = json.optString("connect").ifEmpty { null },
            failed = json.optString("failed").ifEmpty { null },
            id = root.getString("server"),
        )
    }

    /**
     * Надписи сохранённого запуска. Они новее тех, что в настройках: сервер или язык могли сменить,
     * не подключаясь. Не расшифровать (экран после перезагрузки ещё не открывали) — прошлые.
     */
    fun launchLabels(context: Context): Labels? = try {
        labels(launchJson(context))
    } catch (e: Exception) {
        labels(prefs(context))
    }

    /**
     * После обновления VPN поднимается раньше, чем человек откроет приложение, а на диске ещё конфиг
     * прошлой версии. Новое ядро может не понять его, поэтому сначала приводим к нынешнему виду.
     */
    private fun current(context: Context, root: JSONObject, key: String = "config"): String {
        val config = root.getString(key)
        val own = context.packageManager.getPackageInfo(context.packageName, 0).versionName
        if (root.optString("app") == own) return config
        return try {
            GeoNative.upgrade(config)
        } catch (e: Throwable) {
            // Библиотека не загрузилась (это Error, а не Exception): решит само ядро.
            config
        }
    }

    fun prefs(context: Context): SharedPreferences =
        context.getSharedPreferences("abs_vpn", Context.MODE_PRIVATE)

    fun saveLabels(prefs: SharedPreferences, labels: Labels) {
        prefs.edit()
            .putString("label_on", labels.on)
            .putString("label_connecting", labels.connecting)
            .putString("label_off", labels.off)
            .putString("label_disconnect", labels.disconnect)
            .putString("label_channel", labels.channel)
            .putString("label_except", labels.except)
            .putString("label_only", labels.only)
            .putString("label_sites", labels.sites)
            .putString("label_server", labels.server)
            .putString("label_connect", labels.connect)
            .putString("label_failed", labels.failed)
            .apply()
    }

    /** Надписи с прошлого подключения; `null` — VPN ещё ни разу не включали. */
    fun labels(prefs: SharedPreferences): Labels? {
        val on = prefs.getString("label_on", null) ?: return null
        return Labels(
            on = on,
            connecting = prefs.getString("label_connecting", null) ?: return null,
            off = prefs.getString("label_off", null) ?: return null,
            disconnect = prefs.getString("label_disconnect", null) ?: return null,
            channel = prefs.getString("label_channel", null) ?: return null,
            except = prefs.getString("label_except", null),
            only = prefs.getString("label_only", null),
            sites = prefs.getString("label_sites", null),
            server = prefs.getString("label_server", null),
            connect = prefs.getString("label_connect", null),
            failed = prefs.getString("label_failed", null),
        )
    }

    // ------------------------------------------------------------ был ли VPN включён

    private fun bootCount(context: Context): Int =
        Settings.Global.getInt(context.contentResolver, Settings.Global.BOOT_COUNT, 0)

    fun installTime(context: Context): Long = try {
        context.packageManager.getPackageInfo(context.packageName, 0).lastUpdateTime
    } catch (e: Exception) {
        0
    }

    /** VPN включён: запоминаем, чтобы поднять его после перезагрузки или остановки системой. */
    fun markOn(context: Context) {
        prefs(context).edit()
            .putBoolean(WAS_ON, true)
            .putInt(BOOT, bootCount(context))
            .putLong(INSTALL, installTime(context))
            .apply()
    }

    /** VPN выключен человеком, системой по его просьбе или из-за ошибки. */
    fun markOff(context: Context) {
        prefs(context).edit().putBoolean(WAS_ON, false).apply()
    }

    fun wasOn(context: Context): Boolean = prefs(context).getBoolean(WAS_ON, false)

    /**
     * VPN был включён, а процесса нет, хотя телефон не перезагружали и приложение не обновляли:
     * значит, процесс остановила система (или режим экономии батареи производителя).
     */
    fun killedBySystem(context: Context): Boolean {
        val prefs = prefs(context)
        return prefs.getBoolean(WAS_ON, false) &&
            prefs.getInt(BOOT, -1) == bootCount(context) &&
            prefs.getLong(INSTALL, -1) == installTime(context)
    }

    fun hintShown(context: Context): Boolean = prefs(context).getBoolean(HINT_SHOWN, false)

    fun markHintShown(context: Context) {
        prefs(context).edit().putBoolean(HINT_SHOWN, true).apply()
    }

    /**
     * Можно ли поднимать VPN заново. Если процесс падает сразу после подъёма, Android будет
     * перезапускать его снова и снова: после трёх попыток за две минуты сдаёмся.
     */
    fun allowRestore(context: Context, nowMs: Long): Boolean {
        val prefs = prefs(context)
        val recent = nowMs - prefs.getLong(RESTORE_AT, 0) in 0..120_000
        val count = if (recent) prefs.getInt(RESTORE_COUNT, 0) + 1 else 1
        prefs.edit().putLong(RESTORE_AT, nowMs).putInt(RESTORE_COUNT, count).apply()
        return count <= 3
    }

    // ------------------------------------------------------------ геобазы

    /**
     * Папка со вшитыми `geoip.dat` и `geosite.dat`. Файлы лежат внутри APK, а ядро читает их
     * с диска: копируем при первом запуске и после каждого обновления приложения.
     *
     * Папкой пользуются все процессы приложения, поэтому отметка — файл, а не настройки `abs_vpn`:
     * их пишет только :vpn, чужая запись стёрла бы его собственные.
     */
    fun geoDir(context: Context): String {
        val dir = File(context.filesDir, "core")
        val stamp = installTime(context).toString()
        val mark = File(dir, "stamp")
        val fresh = mark.exists() && mark.readText() == stamp && GEO_FILES.all { File(dir, it).length() > 0 }
        if (!fresh) {
            dir.mkdirs()
            for (name in GEO_FILES) {
                val tmp = File(dir, "$name.${android.os.Process.myPid()}.tmp")
                context.assets.open("core/$name").use { input ->
                    tmp.outputStream().use { output -> input.copyTo(output) }
                }
                if (!tmp.renameTo(File(dir, name))) throw IllegalStateException("geo")
            }
            mark.writeText(stamp)
        }
        return dir.path
    }
}
