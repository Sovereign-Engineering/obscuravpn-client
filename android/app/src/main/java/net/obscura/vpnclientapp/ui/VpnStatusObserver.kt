package net.obscura.vpnclientapp.ui

import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import net.obscura.lib.util.Logger
import net.obscura.vpnclientapp.client.ManagerCmd
import net.obscura.vpnclientapp.client.ManagerCmdOk
import net.obscura.vpnclientapp.client.jsonConfig
import net.obscura.vpnclientapp.services.IObscuraVpnService

private val log = Logger(VpnStatusObserver::class)

class VpnStatusObserver(
    private val binder: IObscuraVpnService,
    private val callback: Callback,
) {
    interface Callback {
        suspend fun onStatusChanged(status: ManagerCmdOk.GetStatus)
    }

    suspend fun observe() {
        var knownVersion: String? = null
        // `delay` stops this loop when the coroutine is canceled.
        while (true) {
            try {
                val status =
                    JsonFfiBroadcastReceiver.waitForResponse(
                            this.binder,
                            jsonConfig.encodeToString(ManagerCmd.GetStatus(knownVersion)),
                        )
                        .await()
                        .let { jsonConfig.decodeFromString<ManagerCmdOk.GetStatus>(it) }
                knownVersion = status.version
                log.debug("updated VPN status: $status")
                this.callback.onStatusChanged(status)
            } catch (e: CancellationException) {
                log.debug("VPN status job canceled: ${e.message}")
                throw e
            } catch (e: Throwable) {
                log.error("failed to update VPN status: $e", tr = e)
            }
            delay(10.milliseconds)
        }
    }
}
