import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.security.MessageDigest;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.Base64;
import java.util.List;
import javax.xml.XMLConstants;
import javax.xml.crypto.dsig.*;
import javax.xml.crypto.dsig.dom.DOMValidateContext;
import javax.xml.parsers.DocumentBuilderFactory;
import org.w3c.dom.Element;

// Independent JSR 105 verifier. The worker supplies the expected leaf separately
// from the generated XML. This process never receives credentials or PKCS#12.
public final class Verify {
    static final String DS = XMLSignature.XMLNS;
    static final String XA = "http://uri.etsi.org/01903/v1.3.2#";
    static final String POLICY = "https://cdn.comprobanteselectronicos.go.cr/xml-schemas/"
        + "Resoluci%C3%B3n_General_sobre_disposiciones_t%C3%A9cnicas_"
        + "comprobantes_electr%C3%B3nicos_para_efectos_tributarios.pdf";

    static void require(boolean ok) {
        if (!ok) throw new IllegalArgumentException();
    }

    static Element only(Element parent, String ns, String name) {
        var nodes = parent.getElementsByTagNameNS(ns, name);
        require(nodes.getLength() == 1);
        return (Element)nodes.item(0);
    }

    static void verify() throws Exception {
        var input = new DataInputStream(System.in);
        var der = input.readNBytes(input.readInt());
        var factory = CertificateFactory.getInstance("X.509");
        var leaf = (X509Certificate)factory.generateCertificate(new ByteArrayInputStream(der));
        leaf.checkValidity();
        var parser = DocumentBuilderFactory.newNSInstance();
        parser.setFeature(XMLConstants.FEATURE_SECURE_PROCESSING, true);
        parser.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
        parser.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD, "");
        parser.setAttribute(XMLConstants.ACCESS_EXTERNAL_SCHEMA, "");
        var builder = parser.newDocumentBuilder();
        var original = builder.parse(new ByteArrayInputStream(input.readNBytes(input.readInt())));
        var root = builder.parse(input).getDocumentElement();
        var node = only(root, DS, "Signature");
        require(root.getLastChild() == node);
        var qp = only(node, XA, "QualifyingProperties");
        require(qp.getAttribute("Target").equals("#" + node.getAttribute("Id")));
        var props = only(qp, XA, "SignedProperties");
        var policy = only(props, XA, "SignaturePolicyId");
        require(POLICY.equals(only(policy, XA, "Identifier").getTextContent()));
        require(DigestMethod.SHA256.equals(only(policy, DS, "DigestMethod").getAttribute("Algorithm")));
        require("DWxin1xWOeI8OuWQXazh4VjLWAaCLAA954em7DMh0h8=".equals(
            only(policy, DS, "DigestValue").getTextContent()));
        var signer = only(props, XA, "SigningCertificate");
        require(only(signer, DS, "X509SerialNumber").getTextContent().equals(leaf.getSerialNumber().toString()));
        require(only(signer, DS, "DigestValue").getTextContent().equals(
            Base64.getEncoder().encodeToString(MessageDigest.getInstance("SHA-1").digest(der))));
        require(only(node, DS, "X509Certificate").getTextContent().equals(
            Base64.getEncoder().encodeToString(der)));
        var context = new DOMValidateContext(leaf.getPublicKey(), node);
        context.setProperty("org.jcp.xml.dsig.secureValidation", Boolean.TRUE);
        context.setIdAttributeNS(props, null, "Id");
        var signature = XMLSignatureFactory.getInstance("DOM").unmarshalXMLSignature(context);
        var info = signature.getSignedInfo();
        require(SignatureMethod.RSA_SHA256.equals(info.getSignatureMethod().getAlgorithm()));
        require(CanonicalizationMethod.EXCLUSIVE.equals(info.getCanonicalizationMethod().getAlgorithm()));
        var refs = info.getReferences();
        require(refs.size() == 2 && "".equals(refs.get(0).getURI()));
        require(("xades-" + signature.getId()).equals(props.getAttribute("Id")));
        require(("#" + props.getAttribute("Id")).equals(refs.get(1).getURI()));
        require("http://uri.etsi.org/01903#SignedProperties".equals(refs.get(1).getType()));
        var xpath = only(node, DS, "XPath");
        require(DS.equals(xpath.lookupNamespaceURI("ds")));
        require("not(ancestor-or-self::ds:Signature)".equals(xpath.getTextContent()));
        for (int i = 0; i < 2; i++) {
            var ref = refs.get(i);
            require(DigestMethod.SHA256.equals(ref.getDigestMethod().getAlgorithm()));
            var expected = i == 0 ? List.of(Transform.XPATH, CanonicalizationMethod.EXCLUSIVE)
                                  : List.of(CanonicalizationMethod.EXCLUSIVE);
            require(expected.equals(ref.getTransforms().stream().map(Transform::getAlgorithm).toList()));
        }
        require(signature.validate(context));
        root.removeChild(node);
        require(original.getDocumentElement().isEqualNode(root));
    }

    public static void main(String[] args) {
        try {
            verify();
            System.out.print("VERIFIED");
        } catch (Exception error) {
            System.exit(1);
        }
    }
}
