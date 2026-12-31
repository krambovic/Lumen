package com.lumen.app

import androidx.test.platform.app.InstrumentationRegistry
import com.lumen.core.config.builder.SingboxConfigBuilder
import com.lumen.core.config.builder.SingboxConfigOptions
import com.lumen.core.config.parser.LinkParser
import com.lumen.core.config.parser.NodeExportNormalizer
import java.io.File
import java.util.concurrent.TimeUnit
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class PortableExportDeviceTest {
    @Test fun androidJsonAndBundledCoreAcceptPortableProfiles() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val id = "32dbdaba-013a-4f15-9c64-13c087bcc51b"
        val reality = """{"type":"vless","tag":"Reality","server":"example.com","server_port":443,"uuid":"$id","tls":{"enabled":true,"server_name":"example.org","reality":{"enabled":true,"public_key":"CQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","short_id":"abcd"}}}"""
        val grpc = """{"type":"vmess","tag":"gRPC","server":"example.com","server_port":443,"uuid":"$id","transport":{"type":"grpc","service_name":"my/service"}}"""
        val xhttp = LinkParser.parseSingle("vless://$id@example.com:443?security=reality&type=xhttp&path=%2Fa&extra=%7B%22xPaddingBytes%22%3A%2210-20%22%7D&pbk=key&sid=abcd&fp=firefox#XHTTP")
        val nodes = listOf(reality, grpc, JSONObject(xhttp.outbound).put("tag", xhttp.name).toString())
            .map { LinkParser.parseSingle(it) }
        val exported = NodeExportNormalizer.exportAll(nodes)
        assertEquals(listOf("vless", "vmess", "vless"), exported.lines().map { it.substringBefore("://") })
        val (restored, errors) = LinkParser.parseLinksText(exported)
        assertTrue(errors.isEmpty())
        assertEquals(nodes.map { it.name }, restored.map { it.name })
        assertEquals(xhttp.outbound, restored.last().outbound)
        // VMess links materialize both defaults even when the JSON omitted them.
        val expected = SingboxConfigBuilder.buildOutbound(nodes[1]) + mapOf("alter_id" to 0, "security" to "auto")
        assertEquals(expected, SingboxConfigBuilder.buildOutbound(restored[1]))
        val config = File.createTempFile("reality", ".json", context.cacheDir)
        try {
            config.writeText(SingboxConfigBuilder.buildConfig(restored.first(), SingboxConfigOptions(
                tunMode = false, localSocksPort = 10878, localHttpPort = 0, cacheFileEnabled = false)))
            assertTrue(config.readText().contains("support_x25519mlkem768"))
            val check = ProcessBuilder(File(context.applicationInfo.nativeLibraryDir, "libsingbox.so").absolutePath,
                "check", "-c", config.absolutePath).redirectErrorStream(true).start()
            assertTrue(check.waitFor(20, TimeUnit.SECONDS))
            assertEquals(check.inputStream.bufferedReader().readText(), 0, check.exitValue())
        } finally {
            config.delete()
        }
    }
}
