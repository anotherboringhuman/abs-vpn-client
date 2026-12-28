package top.absvpn.vpn

import android.app.PendingIntent
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService

/**
 * Плитка в шторке: включает и выключает VPN без открытия приложения. Живёт в процессе :vpn,
 * поэтому состояние берёт прямо у службы.
 */
class AbsTileService : TileService() {
    override fun onStartListening() {
        Live.onChange = { render() }
        // Шторку открыли: заодно проверяем, не остановила ли система включённый VPN.
        BootReceiver.revive(this, "шторка")
        render()
    }

    override fun onStopListening() {
        Live.onChange = null
    }

    override fun onClick() {
        if (Live.status.state != TunnelState.OFF) {
            try {
                startService(AbsVpnService.intent(this, AbsVpnService.ACTION_DISCONNECT))
            } catch (e: Exception) {
                Journal.write("плитка: отключить не получилось: ${e.javaClass.simpleName}")
            }
            return
        }
        // Нет разрешения на VPN или ещё ни разу не подключались: это делается в приложении.
        if (VpnService.prepare(this) != null || !Store.hasLaunch(this)) return openApp()
        try {
            AbsVpnService.start(this, AbsVpnService.ACTION_CONNECT)
        } catch (e: Exception) {
            Journal.write("плитка: включить не получилось: ${e.javaClass.simpleName}")
            openApp()
        }
    }

    private fun openApp() {
        val open = packageManager.getLaunchIntentForPackage(packageName) ?: return
        open.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        try {
            if (Build.VERSION.SDK_INT >= 34) {
                startActivityAndCollapse(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE))
            } else {
                @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
                startActivityAndCollapse(open)
            }
        } catch (e: Exception) {
            Journal.write("плитка: приложение не открылось: ${e.javaClass.simpleName}")
        }
    }

    private fun render() {
        val tile = qsTile ?: return
        val state = Live.status.state
        val labels = Store.labels(Store.prefs(this))
        tile.state = if (state == TunnelState.OFF) Tile.STATE_INACTIVE else Tile.STATE_ACTIVE
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.subtitle = when (state) {
                TunnelState.ON -> labels?.on
                TunnelState.OFF -> labels?.off
                else -> labels?.connecting
            }
        }
        tile.updateTile()
    }
}
