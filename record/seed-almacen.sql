-- Invented sample data for the animated pictures (record/record.sh), SQL Server.
IF DB_ID('almacen') IS NOT NULL BEGIN ALTER DATABASE almacen SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE almacen; END
GO
CREATE DATABASE almacen;
GO
USE almacen;
GO
CREATE TABLE proveedores (
  id INT IDENTITY(1,1) PRIMARY KEY,
  razon_social NVARCHAR(100) NOT NULL,
  cuit CHAR(13) NOT NULL UNIQUE,
  activo BIT NOT NULL DEFAULT 1
);
INSERT INTO proveedores (razon_social, cuit) VALUES
 (N'Distribuidora Andina S.A.', '30-71234567-8'), (N'Insumos del Sur S.R.L.', '30-70123456-1'),
 (N'Logística Pampeana', '30-69876543-2'), (N'Mayorista Cuyo', '30-68765432-3'), (N'Importadora del Plata', '30-67654321-4');
CREATE TABLE productos (
  id INT IDENTITY(1,1) PRIMARY KEY,
  proveedor_id INT NOT NULL REFERENCES proveedores (id),
  sku VARCHAR(20) NOT NULL UNIQUE,
  nombre NVARCHAR(80) NOT NULL,
  precio DECIMAL(10,2) NOT NULL,
  stock INT NOT NULL DEFAULT 0,
  alta DATETIME2 NOT NULL DEFAULT SYSDATETIME()
);
INSERT INTO productos (proveedor_id, sku, nombre, precio, stock)
SELECT 1 + n % 5, 'SKU-' + RIGHT('0000' + CAST(n AS VARCHAR(5)), 4), N'Producto ' + RIGHT('000' + CAST(n AS VARCHAR(5)), 3),
       150 + (n * 97) % 9000, (n * 13) % 250
FROM (SELECT TOP 120 ROW_NUMBER() OVER (ORDER BY (SELECT 1)) AS n FROM sys.all_objects) t;
CREATE TABLE movimientos (
  id BIGINT IDENTITY(1,1) PRIMARY KEY,
  producto_id INT NOT NULL REFERENCES productos (id),
  tipo CHAR(1) NOT NULL,
  cantidad INT NOT NULL,
  momento DATETIME2 NOT NULL
);
CREATE INDEX ix_mov_producto ON movimientos (producto_id);
CREATE INDEX ix_mov_momento ON movimientos (momento);
INSERT INTO movimientos (producto_id, tipo, cantidad, momento)
SELECT TOP 60000 1 + ABS(CHECKSUM(NEWID())) % 120, CASE WHEN ABS(CHECKSUM(NEWID())) % 3 = 0 THEN 'S' ELSE 'E' END,
       1 + ABS(CHECKSUM(NEWID())) % 40, DATEADD(MINUTE, -ROW_NUMBER() OVER (ORDER BY (SELECT 1)) * 7, SYSDATETIME())
FROM sys.all_objects a CROSS JOIN sys.all_objects b;
GO
CREATE VIEW v_stock_bajo AS SELECT id, sku, nombre, stock FROM productos WHERE stock < 20;
GO
CREATE PROCEDURE sp_reponer @producto INT, @cantidad INT AS
BEGIN
  UPDATE productos SET stock = stock + @cantidad WHERE id = @producto;
  INSERT INTO movimientos (producto_id, tipo, cantidad, momento) VALUES (@producto, 'E', @cantidad, SYSDATETIME());
END
GO
