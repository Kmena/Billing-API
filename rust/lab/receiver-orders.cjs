'use strict';
// QX_XML_ORDERS for tests/xml/variants.rs, retained from rf01-stag-r2.
function optionalOrders() {
  const location = { provincia: 1, canton: '01', distrito: '02', otrasSenas: 'Entrada de prueba' };
  const cases = {
    'vc-barrio-number': { ...location, barrio: 12345 },
    'vc-barrio-short-number': { ...location, barrio: 12 },
    'vc-trade-number': { tradeName: 2026 },
    'vc-trade-short-number': { tradeName: 1 },
    'vc-barrio-string': { ...location, barrio: '12345' },
    'vc-barrio-short-string': { ...location, barrio: '12' },
    'vc-trade-string': { tradeName: '2026' },
    'vc-trade-short-string': { tradeName: '1' },
    'vc-barrio-absent': { ...location },
    'vc-barrio-null': { ...location, barrio: null },
    'vc-barrio-empty': { ...location, barrio: '' },
    'vc-trade-absent': {},
    'vc-trade-null': { tradeName: null },
    'vc-trade-empty': { tradeName: '' },
    'vc-both': { ...location, barrio: '00123', tradeName: 'Café & Sol' },
  };
  return Object.fromEntries(
    Object.entries(cases).map(([key, fields]) => [
      key,
      {
        receiver: {
          name: 'Receptor de prueba',
          identificationNumber: '3101000001',
          identificationType: '02',
          email: 'compra@example.invalid',
          ...fields,
        },
        currency: 'CRC',
        saleCondition: '01',
        paymentMethod: '01',
        lines: [
          {
            lineNumber: 1,
            cabysCode: '0313100000100',
            description: 'Venta a cero por ciento',
            quantity: '1',
            unitPrice: '125',
            unitMeasure: 'Unid',
            taxCode: '01',
            taxRateCode: '10',
            taxRate: '0',
            taxAmount: '0',
          },
        ],
      },
    ]),
  );
}

module.exports = { optionalOrders };
