package top.absvpn.vpn

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.util.Base64
import java.io.ByteArrayOutputStream
import kotlin.math.roundToInt

/**
 * Какие приложения идут через VPN: выбор человека на экране «Приложения». Текст правил собирает
 * приложение (`Apps::rules` в crates/abs-core/src/apps.rs): режим и по имени пакета на строку.
 */
internal class AppRules(private val only: Boolean, private val names: List<String>) {
    companion object {
        /** Через VPN идут все. */
        val ALL = AppRules(false, emptyList())

        fun parse(text: String): AppRules {
            val lines = text.split('\n').filter { it.isNotEmpty() }
            return when (lines.firstOrNull()) {
                "except" -> AppRules(false, lines.drop(1))
                "only" -> AppRules(true, lines.drop(1))
                else -> ALL
            }
        }
    }

    /**
     * Правила для этого телефона. `uidOf` — номер приложения в системе; `null` — его нет.
     *
     * Из «только выбранных» никого не осталось (всех удалили) — через VPN идут все: иначе мимо
     * пошло бы всё, а человек видел бы «Защищено». Своё приложение в списке не считается: оно
     * всегда внутри VPN, иначе не смогло бы его проверить.
     */
    fun on(own: String, uidOf: (String) -> Int?): Split {
        val apps = LinkedHashMap<String, Int>()
        for (name in names) {
            if (name == own) continue
            uidOf(name)?.let { apps[name] = it }
        }
        return if (apps.isEmpty()) Split.ALL else Split(only, apps)
    }
}

/**
 * Что на самом деле стоит на туннеле. Android запоминает приложения по номеру (uid), а не по имени:
 * удалили и поставили заново — номер другой, и туннель про него не знает.
 */
internal data class Split(val only: Boolean, val apps: Map<String, Int>) {
    companion object {
        val ALL = Split(false, emptyMap())
    }

    /** Через VPN идут все. */
    val all: Boolean get() = apps.isEmpty()

    val mode: String get() = if (only) "only" else "except"

    /**
     * С этим туннелем кто-то пошёл бы мимо VPN, хотя должен идти через него (`now` — как надо):
     * выбранное приложение поставили заново или выбранных не осталось и через VPN должны идти все.
     * В «Все, кроме выбранных» такого не бывает: незнакомый номер идёт через VPN.
     */
    fun leaks(now: Split): Boolean =
        only && (now.all || !apps.values.containsAll(now.apps.values))

    /**
     * Имена для Android. Если они те же, что у прошлого туннеля, он не пересчитывает номера,
     * и приложение, которое поставили заново, остаётся с прежним (Vpn.java,
     * updateLinkPropertiesInPlaceIfPossible). Поэтому в каждом втором туннеле (`twice`) первое имя
     * стоит два раза: список другой, а приложения те же. Своё приложение — всегда внутри VPN:
     * оно проверяет VPN запросом через него.
     */
    fun names(own: String, twice: Boolean): List<String> {
        val names = if (only) listOf(own) + apps.keys else apps.keys.toList()
        return if (twice) names.take(1) + names else names
    }

    /** Без приложений, которых больше нет или которые поставили заново: на них туннель не действует. */
    fun actual(uidOf: (String) -> Int?): Split = copy(apps = apps.filter { (name, uid) -> uidOf(name) == uid })
}

/** Приложения телефона для экрана «Приложения»: те, что видны в меню. Наружу список не уходит. */
internal object AppCatalog {
    private const val ICON_DP = 28

    fun list(context: Context): Map<String, String> {
        val packages = context.packageManager
        val launcher = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val apps = LinkedHashMap<String, String>()
        for (found in packages.queryIntentActivities(launcher, 0)) {
            val info = found.activityInfo?.applicationInfo ?: continue
            if (info.packageName == context.packageName || info.packageName in apps) continue
            apps[info.packageName] = info.loadLabel(packages).toString().trim().ifEmpty { info.packageName }
        }
        return apps
    }

    /** Значок в WebP, base64. `null` — у приложения его не прочитать. */
    fun icon(context: Context, name: String): String? = try {
        val size = (ICON_DP * context.resources.displayMetrics.density).roundToInt().coerceIn(ICON_DP, 128)
        val drawable = context.packageManager.getApplicationIcon(name)
        val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        drawable.setBounds(0, 0, size, size)
        drawable.draw(Canvas(bitmap))
        val out = ByteArrayOutputStream()
        @Suppress("DEPRECATION")
        bitmap.compress(Bitmap.CompressFormat.WEBP, 90, out)
        bitmap.recycle()
        Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
    } catch (e: Exception) {
        null
    }
}
