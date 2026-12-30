"""Only a fixture on the VT06 internal network. Each document and request survives restarts."""
from http.server import HTTPServer, BaseHTTPRequestHandler
from urllib.parse import parse_qs
import os, ssl, base64, datetime as dt, json, hashlib, secrets, re, sqlite3
from pathlib import Path
from lxml import etree as E
from cryptography import x509
from cryptography.hazmat.primitives import serialization as pem
import xmlsec, importlib.util
def key_bytes(k):
    return k.private_bytes(pem.Encoding.PEM,pem.PrivateFormat.PKCS8,pem.NoEncryption())

spec=importlib.util.spec_from_file_location('issuer','/opt/billing/xades.py')
issuer=importlib.util.module_from_spec(spec)
spec.loader.exec_module(issuer)
NS="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeHacienda"
DS="{http://www.w3.org/2000/09/xmldsig#}"
XA="{http://uri.etsi.org/01903/v1.3.2#}"
PATH='/recepcion/v1/recepcion'
def hashval(value):return hashlib.sha256(value).hexdigest()
def stamp():return dt.datetime.now(dt.timezone(dt.timedelta(hours=-6))).isoformat(timespec='seconds')
def payload(raw):
    assert len(raw)<2_000_000 and b'<!DOCTYPE' not in raw
    return E.fromstring(raw,E.XMLParser(no_network=True,resolve_entities=False))

def response(fe):
    out=E.Element('{'+NS+'}MensajeHacienda',nsmap={None:NS})
    get=lambda part:fe.findtext('/'.join('{*}'+tag for tag in part.split('/')))
    def push(field,value):E.SubElement(out,'{'+NS+'}'+field).text=value
    push('Clave',get('Clave'))
    for person in ('Emisor','Receptor'):
        if person=='Receptor' and fe.find('{*}Receptor') is None:continue
        push('Nombre'+person,get(person+'/Nombre'))
        push('TipoIdentificacion'+person,get(person+'/Identificacion/Tipo'))
        push('NumeroCedula'+person,get(person+'/Identificacion/Numero'))
    push('Mensaje','1')
    push('EstadoMensaje','Aceptado')
    push('DetalleMensaje','Laboratorio local VT06')
    push('MontoTotalImpuesto',get('ResumenFactura/TotalImpuesto') or '0')
    push('TotalFactura',get('ResumenFactura/TotalComprobante'))
    label='answer'
    k=pem.load_pem_private_key(Path(label+'.key').read_bytes(),None)
    c=x509.load_pem_x509_certificate(Path(label+'.crt').read_bytes())
    # Reuse the existing XAdES generator and sign a policy-less message as observed in VT03.
    data=issuer.sign(E.tostring(out,encoding='unicode'),k,c,c.public_bytes(pem.Encoding.DER),dt.datetime.utcnow())
    root=payload(data.encode())
    sig=root.find(DS+'Signature')
    props=sig.find('.//'+XA+'SignedProperties')
    policy=props.find('.//'+XA+'SignaturePolicyIdentifier')
    policy.getparent().remove(policy)
    ctx=xmlsec.SignatureContext()
    ctx.register_id(props,'Id')
    ctx.key=xmlsec.Key.from_memory(key_bytes(k),xmlsec.KeyFormat.PEM,None)
    ctx.sign(sig)
    return E.tostring(root,encoding='utf-8',xml_declaration=True)

class Server(BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def send_result(self,code,data=None,headers=None):
        body=json.dumps(data).encode() if data is not None else b''
        self.send_response(code)
        for k,v in (headers or {}).items():self.send_header(k,v)
        self.send_header('Content-Type','application/json')
        self.send_header('Content-Length',str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def event(self,action,clave='',**kw):
        row=dict(at=stamp(),action=action,ref=hashval(clave.encode())[:12] if clave else None,**kw)
        db.execute('insert into events values (?)',(json.dumps(row),))
        db.commit()
    def authorized(self,key=None):
        header=self.headers.get('Authorization','')
        return scope.bound(header,key) if scope is not None else header in tokens
    def do_POST(self):
        size=int(self.headers.get('Content-Length','0'))
        if size<1 or size>2000000:return self.send_result(400)
        body=self.rfile.read(size)
        if self.path=='/auth/realms/rut-stag/protocol/openid-connect/token':
            if scope is not None:
                token=scope.issue(parse_qs(body.decode(),keep_blank_values=True))
                if not token:return self.send_result(403)
            else:
                if parse_qs(body.decode())!={k:[v] for k,v in auth.items()}:return self.send_result(403)
                token=secrets.token_hex(24)
                tokens.add('Bearer '+token)
            self.event('OAUTH')
            return self.send_result(200,dict(access_token=token,token_type='Bearer',expires_in=299))
        if self.path!=PATH:return self.send_result(404)
        if not self.authorized():return self.send_result(401)
        packet=json.loads(body)
        key=packet['clave']
        if scope is not None and not self.authorized(key):return self.send_result(403)
        assert re.fullmatch(r'506[0-9]{47}',key)
        raw=base64.b64decode(packet['comprobanteXml'],validate=True)
        fe=payload(raw)
        kind=E.QName(fe).localname
        types={'FacturaElectronica':'01','NotaCreditoElectronica':'03','NotaDebitoElectronica':'02','TiqueteElectronico':'04'}
        assert kind in types and key==fe.findtext('{*}Clave')
        seq=fe.findtext('{*}NumeroConsecutivo')
        assert key[21:41]==seq and seq[8:10]==types[kind]
        assert fe.tag.startswith('{https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/')
        if kind in ('NotaCreditoElectronica','NotaDebitoElectronica'):
            ref,=fe.findall('{*}InformacionReferencia')
            original=ref.findtext('{*}Numero')
            assert ref.findtext('{*}TipoDocIR')=='01' and ref.findtext('{*}Codigo') in ('01','02')
            parent=db.execute('select body from signed where k=?',(original,)).fetchone()
            assert parent and ref.findtext('{*}FechaEmisionIR')==payload(parent[0]).findtext('{*}FechaEmision')
            assert db.execute("select 1 from docs where k=? and n>=2",(original,)).fetchone()
        issued=fe.findtext('{*}FechaEmision')
        assert dt.datetime.fromisoformat(issued)==dt.datetime.fromisoformat(packet['fecha'].replace('Z','+00:00'))
        for part in ['Emisor','Receptor']:
            if kind=='TiqueteElectronico' and part=='Receptor' and fe.find('{*}Receptor') is None:
                assert not packet.get('receptor')
                continue
            item=fe.find('{*}'+part+'/{*}Identificacion')
            assert packet[part.lower()]==dict(numeroIdentificacion=item.findtext('{*}Numero'),tipoIdentificacion=item.findtext('{*}Tipo'))
        sig,=fe.findall(DS+'Signature')
        if scope is not None:
            if kind!='FacturaElectronica':return self.send_result(403)
            cert=scope.certificate(self.headers['Authorization'],key,packet['emisor']['numeroIdentificacion'])
            if cert is None:return self.send_result(403)
        else:
            cert=Path('issuer.der').read_bytes()
        assert base64.b64decode(sig.findtext('.//'+DS+'X509Certificate'))==cert
        ctx=xmlsec.SignatureContext()
        ctx.register_id(sig.find('.//'+XA+'SignedProperties'),'Id')
        ctx.key=xmlsec.Key.from_memory(cert,xmlsec.KeyFormat.CERT_DER,None)
        ctx.verify(sig)
        received=stamp()
        delay=(dt.datetime.fromisoformat(received)-dt.datetime.fromisoformat(fe.findtext('{*}FechaEmision'))).total_seconds()
        self.event('POST',key,invoiceSha256=hashval(raw),lag=delay)
        if db.execute('select 1 from docs where k=?',(key,)).fetchone():return self.send_result(409)
        db.execute("insert into signed values (?,?)",(key,raw))
        xml=response(fe)
        db.execute("insert into docs values (?,?,0,?)",(key,received,xml))
        db.commit()
        return self.send_result(202,headers={'Location':'https://vt04-sim:8443'+PATH+'/'+key})
    def do_GET(self):
        if not self.authorized():return self.send_result(401)
        key=self.path.removeprefix(PATH+'/')
        if not re.fullmatch(r'506[0-9]{47}',key):return self.send_result(404)
        if scope is not None and not self.authorized(key):return self.send_result(403)
        row=db.execute('select received,n,xml from docs where k=?',(key,)).fetchone()
        if not row:
            self.event('ABSENT',key)
            return self.send_result(400,headers={'X-Error-Cause':'El comprobante ['+key+'] no ha sido recibido.'})
        received,n,xml=row
        db.execute('update docs set n=n+1 where k=?',(key,))
        db.commit()
        state='procesando' if n<1 else 'aceptado'
        msg={'clave':key,'fecha':received,'ind-estado':state}
        if n>=1:msg['respuesta-xml']=base64.b64encode(xml).decode()
        self.event('GET',key,attempt=n+1,state=state,answerSha256=hashval(xml) if n>=1 else None)
        return self.send_result(200,msg)

if __name__=='__main__':
    os.umask(0o077)
    os.chdir('/mock')
    tokens=set()
    scope=None
    if 'BILLING_LAB_SCOPE' in os.environ:
        if os.environ['BILLING_LAB_SCOPE']!='ba01-scope' or not __debug__:raise SystemExit('LAB_SCOPE_CONFIG')
        import runpy
        scope=runpy.run_path('/lab/scope_sim.py')['Scope']()
    else:
        auth=dict(**json.loads(Path('auth.json').read_text()),client_id='api-stag',grant_type='password')
    db=sqlite3.connect('events.db')
    db.execute('create table if not exists events (data text)')
    db.execute('create table if not exists signed (k text primary key,body blob)')
    db.execute('create table if not exists docs (k text primary key, received text, n int, xml blob)')
    tls=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.minimum_version=ssl.TLSVersion.TLSv1_2
    tls.load_cert_chain("tls.crt","tls.key")
    server=HTTPServer(('0.0.0.0',8443),Server)
    server.socket=tls.wrap_socket(server.socket,server_side=True)
    print("TLS fixture ready",flush=True)
    server.serve_forever()
