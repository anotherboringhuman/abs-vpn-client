package top.absvpn.vpn

import android.os.Build
import android.util.Log
import libXray.DialerController
import libXray.LibXray
import libXray.ProcessFinder
import org.json.JSONObject
import java.net.InetAddress
import java.net.InetSocketAddress

/**
 * Все вызовы libXray — только здесь: его API не обещает стабильности (docs/core.md).
 *
 * Проверено по исходникам libXray 26.12.22: один вход `invoke` с `apiVersion: 3`, конфиг передаётся
 * текстом, дескриптор TUN и папка геобаз — в корневом `env` конфига. Ядро в процессе одно:
 * вызывать только из рабочего потока службы, в процессах :vpn и :probe (у каждого своё ядро).
 */
internal object Xray {
    private const val API_VERSION = 3

    /** Ядро отказало. Текст уже очищен от адресов и ключей. */
    class Failure(message: String) : Exception(message)

    private fun invoke(method: String, payload: JSONObject? = null): JSONObject {
        val request = JSONObject().put("apiVersion", API_VERSION).put("method", method)
        if (payload != null) request.put("payload", payload)
        val response = try {
            JSONObject(LibXray.invoke(request.toString()))
        } catch (e: Throwable) {
            throw Failure("$method: ${e.javaClass.simpleName}")
        }
        // Текст ошибки ядра не берём: в нём бывают адреса серверов и ключи.
        if (!response.optBoolean("success")) throw Failure(method)
        return response.optJSONObject("data") ?: JSONObject()
    }

    private fun config(json: String) = JSONObject().put("xrayJson", json)

    /** Проверка конфига без запуска: то же, что `xray run -test`. Только пока ядро остановлено. */
    fun test(json: String) {
        invoke("testXray", config(json))
    }

    fun run(json: String) {
        invoke("runXray", config(json))
    }

    fun stop() {
        invoke("stopXray")
    }

    fun running(): Boolean = try {
        invoke("getXrayState").optBoolean("running")
    } catch (e: Failure) {
        false
    }

    /**
     * Соединения самого ядра идут мимо туннеля: без этого они вернулись бы в TUN по кругу.
     * `protect` — `VpnService.protect`.
     */
    fun protectWith(protect: (Int) -> Boolean) {
        LibXray.registerDialerController(controller(protect))
    }

    /**
     * Чем ядро узнаёт адреса серверов: DNS настоящей сети, запрос идёт мимо туннеля.
     * `server` — `IP:порт`. Вызывать до `run`, `resetDns` — после `stop`.
     */
    fun setDns(protect: (Int) -> Boolean, server: String) {
        try {
            LibXray.setDNS(controller(protect), server)
        } catch (e: Exception) {
            throw Failure("setDNS: ${e.javaClass.simpleName}")
        }
    }

    fun resetDns() {
        LibXray.resetDNS()
    }

    /**
     * Чьё это соединение: по номеру приложения ядро узнаёт те, у которых своя локация. `uidOf` —
     * протокол (`tcp` или `udp`), откуда и куда; `null` — неизвестно, и оно идёт через главный
     * сервер. До Android 10 ядро читает номера само.
     */
    fun findOwnersWith(uidOf: (String, InetSocketAddress, InetSocketAddress) -> Int?) {
        val finder = ProcessFinder { network, fromIp, fromPort, toIp, toPort ->
            val uid = try {
                uidOf(
                    network,
                    InetSocketAddress(InetAddress.getByName(fromIp), fromPort.toInt()),
                    InetSocketAddress(InetAddress.getByName(toIp), toPort.toInt()),
                )
            } catch (e: Exception) {
                null
            }
            (uid ?: -1).toLong()
        }
        LibXray.registerProcessFinder(finder, Build.VERSION.SDK_INT.toLong())
    }

    private fun controller(protect: (Int) -> Boolean) = DialerController { fd -> protect(fd.toInt()) }
}

/**
 * Журнал процесса :vpn: системный лог Android, читается только по USB. Каждая строка проходит
 * фильтр: в журнале остаются id сервера и вид ошибки, но не адреса и не ключи.
 */
internal object Journal {
    private const val TAG = "AbsVpn"
    private val secrets = listOf(
        Regex("[a-zA-Z][a-zA-Z0-9+.-]*://\\S+"),
        Regex("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"),
        Regex("\\b\\d{1,3}(\\.\\d{1,3}){3}\\b"),
        Regex("\\[?[0-9a-fA-F]{0,4}(:[0-9a-fA-F]{0,4}){2,7}]?"),
        Regex("\\b[a-zA-Z0-9-]+(\\.[a-zA-Z0-9-]+)+\\b"),
        Regex("[A-Za-z0-9+/=_-]{20,}"),
    )

    fun clean(text: String): String {
        var out = text.replace('\n', ' ')
        for (pattern in secrets) out = pattern.replace(out, "***")
        return out.take(300)
    }

    fun write(text: String) {
        Log.i(TAG, clean(text))
    }
}
