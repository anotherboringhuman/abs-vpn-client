package top.absvpn.vpn

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.os.SystemClock

/**
 * VPN был включён, а службы нет: поднимаем его заново. Так бывает в трёх случаях.
 *
 * - Телефон перезагрузили или приложение обновили. Если включена «Постоянная VPN», Android
 *   запустит службу и сам: второй запуск она пропустит.
 * - Процесс остановила система. Перезапуска службы от Android ждать нельзя: проверено на
 *   Android 16 — когда процесс VPN убит, система отвязывается от службы раньше, чем замечает
 *   смерть процесса, и служба остаётся «запущенной» без процесса. Поэтому, пока VPN включён,
 *   раз в минуту срабатывает будильник и проверяет, жива ли служба. То же при включённой
 *   «Постоянной VPN»: Android 16 убитую службу сам не поднимает.
 */
class BootReceiver : BroadcastReceiver() {
    companion object {
        private const val ACTION_CHECK = "top.absvpn.vpn.CHECK"
        // Чаще Android повторяющиеся будильники не даёт. Пока VPN включён, процесс и так работает:
        // проверка раз в минуту ничего не стоит. Во сне телефона будильник ждёт пробуждения.
        private const val CHECK_EVERY_MS = 60_000L

        private fun check(context: Context): PendingIntent = PendingIntent.getBroadcast(
            context,
            2,
            Intent(context, BootReceiver::class.java).setAction(ACTION_CHECK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        /** VPN включён: проверять, что служба жива. Телефон ради проверки не будим. */
        fun watch(context: Context) {
            try {
                val alarms = context.getSystemService(Context.ALARM_SERVICE) as AlarmManager
                alarms.setInexactRepeating(
                    AlarmManager.ELAPSED_REALTIME,
                    SystemClock.elapsedRealtime() + CHECK_EVERY_MS,
                    CHECK_EVERY_MS,
                    check(context),
                )
            } catch (e: Exception) {
                Journal.write("проверка службы не назначена: ${e.javaClass.simpleName}")
            }
        }

        /** VPN выключен: проверять нечего. */
        fun unwatch(context: Context) {
            try {
                (context.getSystemService(Context.ALARM_SERVICE) as AlarmManager).cancel(check(context))
            } catch (e: Exception) {
                // Будильника и не было.
            }
        }

        /** Поднимает VPN, если он был включён, а службы нет. */
        fun revive(context: Context, why: String) {
            if (AbsVpnService.alive || !Store.wasOn(context)) return
            try {
                if (VpnService.prepare(context) != null) return
                Journal.write("VPN был включён, службы нет ($why): запускаем")
                AbsVpnService.start(context, AbsVpnService.ACTION_RESTORE)
            } catch (e: Exception) {
                Journal.write("VPN не поднялся ($why): ${e.javaClass.simpleName}")
            }
        }
    }

    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED -> revive(context, "перезагрузка")
            Intent.ACTION_MY_PACKAGE_REPLACED -> revive(context, "обновление")
            ACTION_CHECK -> revive(context, "проверка")
        }
    }
}
