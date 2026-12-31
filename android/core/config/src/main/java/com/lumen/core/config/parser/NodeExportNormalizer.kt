package com.lumen.core.config.parser

import com.lumen.core.config.builder.HybridConfigBuilder
import com.lumen.core.config.builder.SingboxConfigBuilder
import java.net.URLEncoder
import java.util.Base64
import org.json.JSONArray
import org.json.JSONObject

/** Desktop-style portable export. Never replace an outbound with a lossy URI. */
object NodeExportNormalizer {
    fun exportAll(nodes: Iterable<ParsedNode>): String = nodes.map(::export)
        .filter(String::isNotBlank).joinToString("\n")

    fun export(node: ParsedNode): String {
        val raw = node.link.trim()
        require(!node.isProtected && !raw.startsWith(com.lumen.core.config.crypto.ProtectedProfileCodec.PREFIX)) {
            "Protected profiles cannot be exported"
        }
        if (node.scheme.lowercase() in setOf("auto", "singbox_config", "xray_config", "openvpn") ||
            node.outbound.containsKey("_singbox_dependencies")) return compact(raw)
        fun matches(link: String) = runCatching {
            equivalent(node, LinkParser.parseSingle(link))
        }.getOrDefault(false)
        val candidate = runCatching {
            val xray = useXrayFields(node)
            val native = if (xray) xrayEndpoint(node) else SingboxConfigBuilder.buildOutbound(node)
            shareLink(node, native, xray)
        }.getOrNull()
        if (candidate != null && matches(candidate)) return candidate
        if (raw.startsWith("{") || raw.startsWith("[") || !raw.contains("://")) return compact(raw)
        if (matches(raw)) return raw.substringBefore('#') + "#" + encode(node.name)
        return JSONObject((node.outbound["singbox"] as? Map<*, *>) ?: node.outbound)
            .put("tag", node.name).toString()
    }

    private fun useXrayFields(node: ParsedNode): Boolean {
        val stream = node.outbound.map("streamSettings")
        return HybridConfigBuilder.needsXray(node) || "authority" in stream.map("grpcSettings") ||
            "extra" in stream.map("xhttpSettings") || "spiderX" in stream.map("realitySettings")
    }

    private fun equivalent(source: ParsedNode, restored: ParsedNode): Boolean {
        // Dial dependencies, profile DNS and explicitly enabled multiplexing must
        // not disappear simply because the runtime builder supplies defaults.
        if (source.outbound["_dns"] != restored.outbound["_dns"]) return false
        if (useXrayFields(source)) {
            // The sing-box projection omits Xray-only options. Compare the actual
            // stream, settings and extensions before accepting a reconstructed URI.
            return canonicalXray(source) == canonicalXray(restored)
        }
        val mux = source.outbound["mux"] as? Map<*, *>
        if (mux?.get("enabled") == true) return false
        val native = source.outbound["singbox"] as? Map<*, *>
        if ((native?.get("multiplex") as? Map<*, *>)?.get("enabled") == true) return false
        return canonicalOutbound(SingboxConfigBuilder.buildOutbound(source)) ==
            canonicalOutbound(SingboxConfigBuilder.buildOutbound(restored))
    }

    private fun canonicalXray(node: ParsedNode): Any? {
        val out = node.outbound.toMutableMap()
        out.remove("tag")
        if (out.map("mux")["enabled"] == false) out.remove("mux")
        val settings = out.map("settings")
        val next = settings.firstMap("vnext")
        val user = next.firstMap("users")
        if (node.scheme == "vless" && user["encryption"] == "none" &&
            (settings["vnext"] as? List<*>)?.size == 1 && (next["users"] as? List<*>)?.size == 1) {
            out["settings"] = settings + ("vnext" to listOf(next + ("users" to listOf(user - "encryption"))))
        }
        val stream = out.map("streamSettings").mapKeys { it.key.toString() }.toMutableMap()
        stream.putIfAbsent("security", "none")
        stream.putIfAbsent("network", "tcp")
        val reality = stream.map("realitySettings").mapKeys { it.key.toString() }.toMutableMap()
        if (reality["show"] == false) reality.remove("show")
        if ("password" in reality && "publicKey" !in reality) {
            reality["publicKey"] = reality.remove("password")
        }
        stream["realitySettings"] = reality
        out["streamSettings"] = stream
        return canonical(out, strict = true)
    }

    private fun canonicalOutbound(outbound: Map<String, Any?>): Any? {
        val value = outbound.toMutableMap()
        val tls = value["tls"] as? Map<*, *>
        if (tls?.get("enabled") == true && tls["server_name"]?.toString().isNullOrEmpty()) {
            value["tls"] = tls + ("server_name" to value["server"])
        }
        val reality = value.map("tls").map("reality")
        // The VLESS link builder enables this automatically. An explicit false
        // must still fail the comparison and keep the native configuration.
        if (reality["enabled"] == true && !reality.containsKey("support_x25519mlkem768")) {
            value["tls"] = value.map("tls") + ("reality" to (reality + ("support_x25519mlkem768" to true)))
        }
        if (reality["enabled"] == true && "utls" !in value.map("tls")) {
            value["tls"] = value.map("tls") + ("utls" to mapOf("enabled" to true, "fingerprint" to "chrome"))
        }
        val transport = value.map("transport")
        if (transport["type"] == "xhttp" && transport["x_padding_bytes"] == "100-1000") {
            value["transport"] = transport - "x_padding_bytes"
        }
        if (transport["type"] == "ws") {
            val headers = transport.map("headers")
            val host = headers.keys.singleOrNull { it.toString().equals("Host", ignoreCase = true) }
            if (host != null) value["transport"] = transport + ("headers" to ((headers - host) + ("Host" to headers[host])))
        }
        if (value.map("multiplex")["enabled"] == false) value.remove("multiplex")
        if (value["type"] == "vmess" && value["security"] == "auto") value.remove("security")
        if (value["type"] == "vless" && value["encryption"] == "none") value.remove("encryption")
        value["server_port"]?.toString()?.toIntOrNull()?.let { value["server_port"] = it }
        value["server"]?.toString()?.takeIf { ':' in it }?.let { value["server"] = it.removeSurrounding("[", "]") }
        if (value["alter_id"] == 0) value.remove("alter_id")
        if (value["type"] == "socks" && value["version"]?.toString() == "5") value.remove("version")
        return canonical(value)
    }

    private fun canonical(value: Any?, strict: Boolean = false): Any? = when (value) {
        is Map<*, *> -> value.entries.filter { strict || it.key != "tag" }
            .mapNotNull { (key, item) -> canonical(item, strict)?.let { key.toString() to it } }.toMap()
            .takeIf { it.isNotEmpty() }
        is List<*> -> value.mapNotNull { canonical(it, strict) }.takeIf { it.isNotEmpty() }
        is Number -> value.toString().toBigDecimalOrNull()?.stripTrailingZeros()
        false -> if (strict) false else null
        null, "" -> null
        else -> value
    }

    // Some Xray transports cannot be built as sing-box outbounds at all.
    private fun xrayEndpoint(node: ParsedNode): Map<String, Any?> {
        val settings = node.outbound.map("settings")
        val server = settings.firstMap("servers")
        val user = settings.firstMap("vnext").firstMap("users")
        return mapOf("type" to node.scheme, "password" to server["password"],
            "uuid" to user["id"], "flow" to user["flow"], "encryption" to user["encryption"],
            "packet_encoding" to user["packetEncoding"], "alter_id" to user["alterId"], "security" to user["security"])
    }

    private fun xrayParams(stream: Map<*, *>, param: (String, Any?) -> Unit) {
        val security = stream.text("security").ifBlank { "none" }
        param("security", security)
        val tls = stream.map(if (security == "reality") "realitySettings" else "tlsSettings")
        param("sni", tls["serverName"])
        param("fp", tls["fingerprint"])
        param("alpn", tls["alpn"])
        param("pbk", tls["publicKey"] ?: tls["password"])
        param("sid", tls["shortId"])
        param("spx", tls["spiderX"])
        param("pqv", tls["mldsa65Verify"])
        param("pcs", tls["pinnedPeerCertSha256"])
        param("pinSHA256", tls["certificatePublicKeySha256"])
        param("ech", tls["echConfigList"])
        param("echForceQuery", tls["echForceQuery"])
        param("vcn", tls["verifyPeerCertByName"])
        if (tls["allowInsecure"] == true) param("allowInsecure", "1")
        (stream["finalMask"] as? Map<*, *>)?.let { param("fm", JSONObject(it).toString()) }
        val network = stream.text("network").ifBlank { "tcp" }
        param("type", network)
        val transport = stream.map(if (network == "h2") "httpSettings" else "${network}Settings")
        param("path", transport["path"])
        param("host", transport.map("headers")["Host"] ?: transport["host"])
        param("serviceName", transport["serviceName"])
        param("authority", transport["authority"])
        param("mode", transport["mode"])
        (transport["extra"] as? Map<*, *>)?.let { param("extra", JSONObject(it).toString()) }
        val header = transport.map("header")
        param("headerType", header["type"])
        if (network == "kcp") {
            for (key in listOf("mtu", "tti", "uplinkCapacity", "downlinkCapacity", "readBufferSize",
                "writeBufferSize", "seed", "congestion")) param(key, transport[key])
        } else if (header["type"] == "http") {
            param("path", header.map("request")["path"])
            param("host", header.map("request").map("headers")["Host"])
        }
    }

    private fun shareLink(node: ParsedNode, native: Map<String, Any?>, xray: Boolean): String? {
        val type = native.text("type")
        val params = linkedMapOf<String, String>()
        fun param(key: String, value: Any?) {
            val text = when (value) { is List<*> -> value.joinToString(","); null -> ""; else -> value.toString() }
            if (text.isNotBlank()) params[key] = text
        }
        val tls = native.map("tls")
        val reality = tls.map("reality")
        param("sni", tls["server_name"])
        param("alpn", tls["alpn"])
        param("fp", tls.map("utls")["fingerprint"])
        if (tls["insecure"] == true) param("allowInsecure", "1")
        param("pinSHA256", tls["certificate_public_key_sha256"])
        val host = native.text("server").ifBlank { node.server }.removePrefix("[").removeSuffix("]")
        val port = native["server_port"]?.toString()?.toIntOrNull() ?: node.port
        val authority = "${if (':' in host) "[$host]" else host}:$port"
        fun uri(scheme: String, credentials: String = "", endpoint: String = authority): String =
            "$scheme://${if (credentials.isEmpty()) "" else "$credentials@"}$endpoint" +
                params.entries.joinToString("&", prefix = if (params.isEmpty()) "" else "?") { (k, v) -> "${encode(k)}=${encode(v)}" } +
                "#${encode(node.name)}"
        fun credentials() = if (native.text("username").isEmpty()) "" else
            "${encode(native.text("username"))}:${encode(native.text("password"))}"
        if (type !in setOf("wireguard", "awg", "masque", "warp") && (host.isBlank() || port !in 1..65535)) return null
        when (type) {
            "vless", "vmess", "trojan" -> {
                val transport = native.map("transport")
                val network = transport.text("type").ifBlank { "tcp" }
                param("type", network)
                param("security", if (reality["enabled"] == true) "reality" else if (tls["enabled"] == true) "tls" else "none")
                param("pbk", reality["public_key"])
                param("sid", reality["short_id"])
                val path = transport.text("path")
                val earlyData = transport["max_early_data"]
                param("path", if (network == "ws" && earlyData != null)
                    path + (if ('?' in path) "&" else "?") + "ed=$earlyData" else path)
                val hostHeader = transport.map("headers").entries.firstOrNull {
                    it.key.toString().equals("Host", ignoreCase = true)
                }
                param("host", hostHeader?.value ?: transport["host"])
                param("serviceName", transport["service_name"])
                param("mode", transport["mode"])
                if (xray) {
                    params.clear()
                    xrayParams(node.outbound.map("streamSettings"), ::param)
                }
                if (type == "vless") {
                    if (native.text("uuid").isBlank()) return null
                    param("flow", native["flow"])
                    param("encryption", native["encryption"] ?: "none")
                    param("packetEncoding", native["packet_encoding"] ?: if (xray) null else "none")
                    return uri("vless", encode(native.text("uuid")))
                }
                if (type == "trojan") {
                    if (native.text("password").isBlank()) return null
                    return uri("trojan", encode(native.text("password")))
                }
                if (native.text("uuid").isBlank()) return null
                val payload = linkedMapOf<String, Any?>("v" to "2", "ps" to node.name, "add" to host,
                    "port" to port, "id" to native["uuid"], "aid" to (native["alter_id"] ?: 0),
                    "scy" to (native["security"] ?: "auto"), "net" to params["type"],
                    "tls" to params["security"], "host" to params["host"], "path" to (params["path"] ?: params["serviceName"]),
                    "serviceName" to params["serviceName"], "authority" to params["authority"],
                    "sni" to params["sni"], "alpn" to params["alpn"], "fp" to params["fp"],
                    "allowInsecure" to params["allowInsecure"], "pinSHA256" to params["pinSHA256"])
                return "vmess://" + Base64.getEncoder().encodeToString(JSONObject(payload).toString().toByteArray(Charsets.UTF_8))
            }
            "shadowsocks" -> {
                val method = native.text("method")
                if (method.isBlank() || (native.text("password").isBlank() && method != "none")) return null
                param("plugin", listOf(native.text("plugin"), native.text("plugin_opts")).filter(String::isNotBlank).joinToString(";"))
                return uri("ss", Base64.getUrlEncoder().withoutPadding().encodeToString("$method:${native.text("password")}".toByteArray(Charsets.UTF_8)))
            }
            "socks", "http" -> return uri(if (type == "http" && tls["enabled"] == true) "https" else type, credentials())
            "hysteria", "hysteria2" -> {
                val password = native.text(if (type == "hysteria") "auth_str" else "password")
                if (password.isBlank()) return null
                for (key in listOf("protocol", "up_mbps", "down_mbps", "server_ports", "hop_interval")) param(key, native[key])
                val obfs = native["obfs"]
                if (obfs is Map<*, *>) { param("obfs", obfs["type"]); param("obfs-password", obfs["password"]) }
                else param("obfs", obfs)
                return uri(type, encode(password))
            }
            "tuic" -> {
                if (native.text("uuid").isBlank()) return null
                for (key in listOf("congestion_control", "udp_relay_mode", "zero_rtt_handshake")) param(key, native[key])
                return uri(type, "${encode(native.text("uuid"))}:${encode(native.text("password"))}")
            }
            "anytls" -> {
                if (native.text("password").isBlank()) return null
                for (key in listOf("idle_session_check_interval", "idle_session_timeout", "min_idle_session")) param(key, native[key])
                return uri(type, encode(native.text("password")))
            }
            "naive", "mieru" -> {
                if (native.text("username").isBlank() || native.text("password").isBlank()) return null
                for (key in listOf("quic", "insecure_concurrency", "quic_congestion_control", "server_ports", "transport", "multiplexing", "traffic_pattern")) param(key, native[key])
                return uri(type, credentials())
            }
            "wireguard", "awg" -> {
                val peers = native["peers"] as? List<*> ?: return null
                if (peers.size != 1) return null
                val peer = peers.first() as? Map<*, *> ?: return null
                val key = native.text("private_key")
                if (key.isBlank() || peer["public_key"]?.toString().isNullOrBlank()) return null
                params.clear()
                param("publickey", peer["public_key"])
                param("ip", native["address"])
                param("allowedips", peer["allowed_ips"])
                param("presharedkey", peer["pre_shared_key"])
                param("keepalive", peer["persistent_keepalive_interval"])
                param("reserved", peer["reserved"])
                param("mtu", native["mtu"])
                param("dns", node.outbound["_dns"])
                native.map("amnezia").forEach { (k, v) -> param(k.toString(), v) }
                val peerHost = (peer["address"] ?: peer["server"] ?: node.server).toString().removePrefix("[").removeSuffix("]")
                val peerPort = peer["port"] ?: peer["server_port"] ?: node.port
                return uri(if (native.map("amnezia").isEmpty() && node.scheme != "awg") "wireguard" else "awg",
                    encode(key), "${if (':' in peerHost) "[$peerHost]" else peerHost}:$peerPort")
            }
            "masque" -> {
                // Registered profiles have a URI; direct endpoints with tunnel
                // keys and addresses require JSON to remain usable.
                if (listOf("private_key", "public_key", "address", "server").any { native[it] != null }) return null
                val profile = native.map("profile")
                if (profile.text("id").isBlank() || profile["private_key"] != null) return null
                for (key in listOf("system", "name", "use_http2", "use_ipv6", "udp_timeout", "udp_keepalive_period", "reconnect_delay", "congestion_controller", "allowed_ips")) param(key, native[key])
                return uri("masque", encode(profile.text("auth_token")), encode(profile.text("id")))
            }
        }
        return null
    }

    private fun encode(value: String): String = URLEncoder.encode(value, "UTF-8").replace("+", "%20")
    private fun Map<*, *>.text(key: String): String = this[key]?.toString().orEmpty()
    private fun Map<*, *>.firstMap(key: String): Map<*, *> =
        (this[key] as? List<*>)?.firstOrNull() as? Map<*, *> ?: emptyMap<Any, Any>()
    private fun Map<*, *>.map(key: String): Map<*, *> = this[key] as? Map<*, *> ?: emptyMap<Any, Any>()
    private fun compact(raw: String): String = runCatching {
        when { raw.startsWith("{") -> JSONObject(raw).toString(); raw.startsWith("[") -> JSONArray(raw).toString(); else -> raw }
    }.getOrDefault(raw)
}
