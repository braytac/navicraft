-- Invented sample data for the animated pictures (record/record.sh).
-- MariaDB 10.x+ (uses the seq_1_to_N tables of the Sequence engine).

DROP DATABASE IF EXISTS comercial;
DROP DATABASE IF EXISTS rrhh;
DROP DATABASE IF EXISTS sandbox;
CREATE DATABASE comercial CHARACTER SET utf8mb4;
CREATE DATABASE rrhh CHARACTER SET utf8mb4;
CREATE DATABASE sandbox CHARACTER SET utf8mb4;

USE comercial;

CREATE TABLE categorias (
  id INT AUTO_INCREMENT PRIMARY KEY,
  nombre VARCHAR(60) NOT NULL,
  UNIQUE KEY uk_nombre (nombre)
) ENGINE=InnoDB;
INSERT INTO categorias (nombre) VALUES
  ('Almacén'), ('Bebidas'), ('Limpieza'), ('Electrónica'), ('Librería'), ('Jardín'), ('Mascotas'), ('Perfumería');

CREATE TABLE clientes (
  id INT AUTO_INCREMENT PRIMARY KEY,
  nombre VARCHAR(100) NOT NULL,
  email VARCHAR(120) NOT NULL,
  ciudad VARCHAR(60),
  alta DATE NOT NULL,
  UNIQUE KEY uk_email (email),
  KEY idx_ciudad (ciudad)
) ENGINE=InnoDB;
INSERT INTO clientes (nombre, email, ciudad, alta)
SELECT CONCAT(ELT(1 + seq % 12, 'Ana', 'Bruno', 'Carla', 'Diego', 'Elena', 'Facundo', 'Gabriela', 'Hernán', 'Inés', 'Julián', 'Lucía', 'Martín'),
              ' ', ELT(1 + (seq * 7) % 10, 'Pérez', 'Gómez', 'Ríos', 'Sosa', 'Acosta', 'Benítez', 'Molina', 'Ortiz', 'Silva', 'Torres')),
       CONCAT('cliente', seq, '@ejemplo.com'),
       ELT(1 + (seq * 3) % 8, 'La Plata', 'Rosario', 'Córdoba', 'Mendoza', 'Salta', 'Neuquén', 'Mar del Plata', 'Tucumán'),
       DATE '2021-01-01' + INTERVAL (seq * 37) % 1400 DAY
FROM seq_1_to_400;

CREATE TABLE productos (
  id INT AUTO_INCREMENT PRIMARY KEY,
  categoria_id INT NOT NULL,
  nombre VARCHAR(80) NOT NULL,
  precio DECIMAL(10,2) NOT NULL,
  stock INT NOT NULL DEFAULT 0,
  KEY idx_categoria (categoria_id),
  CONSTRAINT fk_prod_categoria FOREIGN KEY (categoria_id) REFERENCES categorias (id)
) ENGINE=InnoDB;
INSERT INTO productos (categoria_id, nombre, precio, stock)
SELECT 1 + seq % 8, CONCAT('Producto ', LPAD(seq, 3, '0')), ROUND(150 + (seq * 97) % 9000, 2), (seq * 13) % 250
FROM seq_1_to_120;

CREATE TABLE pedidos (
  id INT AUTO_INCREMENT PRIMARY KEY,
  cliente_id INT NOT NULL,
  fecha DATETIME NOT NULL,
  estado ENUM('pendiente','pagado','enviado','cancelado') NOT NULL DEFAULT 'pendiente',
  total DECIMAL(12,2) NOT NULL DEFAULT 0,
  KEY idx_cliente (cliente_id),
  KEY idx_fecha_estado (fecha, estado),
  CONSTRAINT fk_pedido_cliente FOREIGN KEY (cliente_id) REFERENCES clientes (id),
  CONSTRAINT chk_total CHECK (total >= 0)
) ENGINE=InnoDB;
INSERT INTO pedidos (cliente_id, fecha, estado, total)
SELECT 1 + (seq * 17) % 400, TIMESTAMP '2024-01-01 09:00:00' + INTERVAL (seq * 211) % 500000 MINUTE,
       ELT(1 + seq % 9, 'pagado', 'enviado', 'pagado', 'enviado', 'pendiente', 'pagado', 'enviado', 'cancelado', 'pagado'),
       ROUND(500 + (seq * 389) % 45000, 2)
FROM seq_1_to_2500;

CREATE TABLE detalle_pedidos (
  pedido_id INT NOT NULL,
  producto_id INT NOT NULL,
  cantidad INT NOT NULL,
  precio DECIMAL(10,2) NOT NULL,
  PRIMARY KEY (pedido_id, producto_id),
  KEY idx_producto (producto_id),
  CONSTRAINT fk_det_pedido FOREIGN KEY (pedido_id) REFERENCES pedidos (id),
  CONSTRAINT fk_det_producto FOREIGN KEY (producto_id) REFERENCES productos (id)
) ENGINE=InnoDB;
INSERT IGNORE INTO detalle_pedidos
SELECT 1 + seq % 2500, 1 + (seq * 7) % 120, 1 + seq % 5, ROUND(150 + (seq * 97) % 9000, 2) FROM seq_1_to_7000;

-- Large table: activates the bulk pipeline of the data transfer.
CREATE TABLE movimientos (
  id BIGINT AUTO_INCREMENT PRIMARY KEY,
  producto_id INT NOT NULL,
  fecha DATETIME NOT NULL,
  tipo ENUM('entrada','salida','ajuste') NOT NULL,
  cantidad INT NOT NULL,
  referencia VARCHAR(40) NOT NULL,
  detalle VARCHAR(255),
  UNIQUE KEY uk_referencia (referencia),
  KEY idx_producto_fecha (producto_id, fecha),
  KEY idx_tipo (tipo),
  FULLTEXT KEY ft_detalle (detalle)
) ENGINE=InnoDB;
INSERT INTO movimientos (producto_id, fecha, tipo, cantidad, referencia, detalle)
SELECT 1 + seq % 120, TIMESTAMP '2023-01-01 00:00:00' + INTERVAL seq * 3 MINUTE,
       ELT(1 + seq % 3, 'entrada', 'salida', 'ajuste'), 1 + seq % 40, CONCAT('MOV-', LPAD(seq, 7, '0')),
       CONCAT('Remito ', seq % 9000, ' · depósito ', ELT(1 + seq % 4, 'central', 'norte', 'sur', 'oeste'), ' · lote ', seq % 777)
FROM seq_1_to_180000;

CREATE VIEW v_ventas_por_ciudad AS
SELECT c.ciudad, COUNT(p.id) AS pedidos, SUM(p.total) AS total
FROM clientes c JOIN pedidos p ON p.cliente_id = c.id
WHERE p.estado <> 'cancelado'
GROUP BY c.ciudad;

DELIMITER //
CREATE TRIGGER trg_detalle_stock AFTER INSERT ON detalle_pedidos FOR EACH ROW
BEGIN
  UPDATE productos SET stock = stock - NEW.cantidad WHERE id = NEW.producto_id;
END//
DELIMITER ;

USE rrhh;
CREATE TABLE departamentos (
  id INT AUTO_INCREMENT PRIMARY KEY,
  nombre VARCHAR(60) NOT NULL
) ENGINE=InnoDB;
INSERT INTO departamentos (nombre) VALUES ('Administración'), ('Ventas'), ('Logística'), ('Sistemas'), ('Compras');
CREATE TABLE empleados (
  id INT AUTO_INCREMENT PRIMARY KEY,
  departamento_id INT NOT NULL,
  nombre VARCHAR(100) NOT NULL,
  ingreso DATE NOT NULL,
  sueldo DECIMAL(12,2) NOT NULL,
  KEY idx_depto (departamento_id),
  CONSTRAINT fk_emp_depto FOREIGN KEY (departamento_id) REFERENCES departamentos (id)
) ENGINE=InnoDB;
INSERT INTO empleados (departamento_id, nombre, ingreso, sueldo)
SELECT 1 + seq % 5, CONCAT('Empleado ', seq), DATE '2015-03-01' + INTERVAL seq * 41 DAY, 450000 + (seq * 7919) % 900000
FROM seq_1_to_60;
CREATE TABLE nominas (
  id INT AUTO_INCREMENT PRIMARY KEY,
  empleado_id INT NOT NULL,
  periodo CHAR(7) NOT NULL,
  bruto DECIMAL(12,2) NOT NULL,
  KEY idx_emp (empleado_id),
  CONSTRAINT fk_nom_emp FOREIGN KEY (empleado_id) REFERENCES empleados (id)
) ENGINE=InnoDB;
INSERT INTO nominas (empleado_id, periodo, bruto)
SELECT 1 + seq % 60, DATE_FORMAT(DATE '2024-01-01' + INTERVAL seq % 12 MONTH, '%Y-%m'), 450000 + (seq * 7919) % 900000
FROM seq_1_to_720;

-- Accounts for the users and roles editor.
DROP USER IF EXISTS 'app_web'@'%';
DROP USER IF EXISTS 'reportes'@'10.0.%';
DROP USER IF EXISTS 'backup'@'localhost';
DROP ROLE IF EXISTS rol_ventas;
DROP ROLE IF EXISTS rol_lectura;
CREATE ROLE rol_ventas;
CREATE ROLE rol_lectura;
GRANT SELECT, INSERT, UPDATE ON comercial.* TO rol_ventas;
GRANT SELECT ON comercial.* TO rol_lectura;
GRANT SELECT ON rrhh.* TO rol_lectura;
CREATE USER 'app_web'@'%' IDENTIFIED BY 'app_web_demo';
GRANT SELECT, INSERT, UPDATE, DELETE ON comercial.* TO 'app_web'@'%';
GRANT SELECT ON rrhh.empleados TO 'app_web'@'%';
GRANT rol_ventas TO 'app_web'@'%';
CREATE USER 'reportes'@'10.0.%' IDENTIFIED BY 'reportes_demo';
GRANT rol_lectura TO 'reportes'@'10.0.%';
CREATE USER 'backup'@'localhost' IDENTIFIED BY 'backup_demo';
GRANT SELECT, LOCK TABLES, SHOW VIEW, EVENT, TRIGGER ON *.* TO 'backup'@'localhost';
