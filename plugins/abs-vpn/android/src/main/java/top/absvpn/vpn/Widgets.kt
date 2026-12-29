package top.absvpn.vpn

import android.app.AppOpsManager
import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Process
import android.view.View
import android.widget.RemoteViews

/** Что показать на виджете. Отдельно от Android: решение проверяют тесты (WidgetTest.kt). */
internal data class WidgetFace(
    val look: Look,
    val press: Press,
    /** Состояние словом; `null` — надписей ещё нет, берём свою. */
    val title: String?,
    /** Вторая строка; `null` — просьба открыть приложение. */
    val detail: String?,
    /** Что сделает кнопка: для читалки экрана. */
    val action: String?,
) {
    enum class Look { OFF, BUSY, ON }

    enum class Press { CONNECT, DISCONNECT, OPEN }

    companion object {
        /** `ready` — VPN можно включить без приложения: разрешение есть, запуск сохранён. */
        fun of(status: Status, labels: Labels?, ready: Boolean): WidgetFace {
            val server = labels?.server.orEmpty()
            return when (status.state) {
                TunnelState.ON -> WidgetFace(
                    Look.ON,
                    Press.DISCONNECT,
                    // «Подключено · Германия»: название сервера стоит своей строкой.
                    labels?.on?.removeSuffix(" · $server"),
                    server,
                    labels?.disconnect,
                )
                TunnelState.OFF -> when {
                    !ready || labels == null -> WidgetFace(Look.OFF, Press.OPEN, labels?.off, null, null)
                    // Почему не получилось, объяснит приложение. Выбрали другой сервер — ошибка уже не о нём.
                    status.error != null && status.error != TunnelError.OTHER_VPN && labels.failed != null &&
                        (labels.id == null || labels.id == status.server) ->
                        WidgetFace(Look.OFF, Press.CONNECT, labels.off, labels.failed, labels.connect)
                    else -> WidgetFace(Look.OFF, Press.CONNECT, labels.off, server, labels.connect)
                }
                else -> WidgetFace(Look.BUSY, Press.DISCONNECT, labels?.connecting, server, labels?.disconnect)
            }
        }
    }
}

/**
 * Виджеты рабочего стола: круглая кнопка и строка «состояние, сервер, кнопка». Живут в процессе
 * :vpn, поэтому состояние берут прямо у службы, как плитка. Рисует их лаунчер по нашей разметке.
 *
 * Кнопка запускает службу напрямую, без приложения: нажатие на виджет Android считает действием
 * человека и разрешает такой запуск из фона.
 */
internal object Widgets {
    const val ACTION_REFRESH = "top.absvpn.vpn.WIDGETS"

    private val kinds = mapOf(
        "button" to ButtonWidget::class.java,
        "status" to StatusWidget::class.java,
    )

    private fun ids(context: Context, kind: Class<*>): IntArray = try {
        AppWidgetManager.getInstance(context)?.getAppWidgetIds(ComponentName(context, kind)) ?: IntArray(0)
    } catch (e: Exception) {
        // Система без виджетов.
        IntArray(0)
    }

    /** Перерисовать. Только из процесса :vpn: в остальных состояния туннеля нет. */
    fun update(context: Context, labels: Labels?) {
        for ((name, kind) in kinds) {
            val ids = ids(context, kind)
            if (ids.isEmpty()) continue
            try {
                AppWidgetManager.getInstance(context).updateAppWidget(ids, views(context, name == "status", labels))
            } catch (e: Exception) {
                Journal.write("виджет не обновился: ${e.javaClass.simpleName}")
            }
        }
    }

    /** Приложение сохранило другой сервер или язык: просим :vpn перерисовать виджеты, если они есть. */
    fun refresh(context: Context) {
        val kind = kinds.values.firstOrNull { ids(context, it).isNotEmpty() } ?: return
        context.sendBroadcast(Intent(context, kind).setAction(ACTION_REFRESH))
    }

    /** Окно Android «Добавить на главный экран». `false` — лаунчер так не умеет. */
    fun pin(context: Context, name: String): Boolean {
        val kind = kinds[name] ?: return false
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return false
        return try {
            val manager = AppWidgetManager.getInstance(context)
            manager.isRequestPinAppWidgetSupported &&
                manager.requestPinAppWidget(ComponentName(context, kind), null, null)
        } catch (e: Exception) {
            false
        }
    }

    /**
     * Человек уже разрешал VPN. `VpnService.prepare` для вопроса не годится: если VPN включён
     * в другом приложении, он его отключает.
     */
    private fun allowed(context: Context): Boolean = try {
        val ops = context.getSystemService(Context.APP_OPS_SERVICE) as AppOpsManager
        @Suppress("DEPRECATION")
        ops.checkOpNoThrow("android:activate_vpn", Process.myUid(), context.packageName) == AppOpsManager.MODE_ALLOWED
    } catch (e: Exception) {
        // Спросить не вышло: если разрешения нет, об этом скажет само подключение.
        true
    }

    private fun views(context: Context, wide: Boolean, labels: Labels?): RemoteViews {
        val face = WidgetFace.of(Live.status, labels, Store.hasLaunch(context) && allowed(context))
        val views = RemoteViews(
            context.packageName,
            if (wide) R.layout.abs_widget_status else R.layout.abs_widget_button,
        )
        val title = face.title ?: context.getString(R.string.abs_widget_off)
        val open = open(context)
        val press = when (face.press) {
            WidgetFace.Press.CONNECT -> service(context, 3, AbsVpnService.ACTION_CONNECT, starts = true)
            WidgetFace.Press.DISCONNECT -> service(context, 1, AbsVpnService.ACTION_DISCONNECT, starts = false)
            WidgetFace.Press.OPEN -> open
        }
        views.setImageViewResource(
            R.id.abs_widget_disc,
            when (face.look) {
                WidgetFace.Look.OFF -> R.drawable.abs_widget_disc_off
                WidgetFace.Look.BUSY -> R.drawable.abs_widget_disc_busy
                WidgetFace.Look.ON -> R.drawable.abs_widget_disc_on
            },
        )
        views.setViewVisibility(R.id.abs_widget_busy, if (face.look == WidgetFace.Look.BUSY) View.VISIBLE else View.GONE)
        views.setOnClickPendingIntent(R.id.abs_widget_press, press)
        val action = face.action ?: context.getString(R.string.abs_widget_setup)
        if (wide) {
            views.setTextViewText(R.id.abs_widget_title, title)
            val detail = face.detail ?: context.getString(R.string.abs_widget_setup)
            views.setTextViewText(R.id.abs_widget_detail, detail)
            views.setViewVisibility(R.id.abs_widget_detail, if (detail.isEmpty()) View.GONE else View.VISIBLE)
            views.setContentDescription(R.id.abs_widget_press, action)
            views.setOnClickPendingIntent(android.R.id.background, open)
        } else {
            // Слова рядом с кнопкой нет: состояние называет описание.
            views.setContentDescription(R.id.abs_widget_press, "$title. $action")
        }
        return views
    }

    private const val FLAGS = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT

    private fun open(context: Context): PendingIntent? =
        context.packageManager.getLaunchIntentForPackage(context.packageName)
            ?.let { PendingIntent.getActivity(context, 0, it, FLAGS) }

    private fun service(context: Context, code: Int, action: String, starts: Boolean): PendingIntent {
        val intent = AbsVpnService.intent(context, action)
        return if (starts && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            PendingIntent.getForegroundService(context, code, intent, FLAGS)
        } else {
            PendingIntent.getService(context, code, intent, FLAGS)
        }
    }
}

/** Виджет поставили, телефон перезагрузили, приложение обновили или в нём выбрали другой сервер. */
abstract class AbsWidget : AppWidgetProvider() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == Widgets.ACTION_REFRESH) Widgets.update(context, Store.launchLabels(context))
        else super.onReceive(context, intent)
    }

    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) =
        Widgets.update(context, Store.launchLabels(context))
}

/** Круглая кнопка: включить и выключить. */
class ButtonWidget : AbsWidget()

/** Состояние, выбранный сервер и кнопка. */
class StatusWidget : AbsWidget()
