CREATE TABLE reaxium_device (
 device_id BIGINT PRIMARY KEY,device_serial VARCHAR(100),status_id INT,
 configured INT NOT NULL DEFAULT 0,business_id INT,device_label VARCHAR(100),
 device_token VARCHAR(100),created_at DATETIME(6) NULL,last_update TIMESTAMP(6) NULL,
 internal_note TEXT,device_extra JSON
);
INSERT INTO reaxium_device VALUES
 (935,'SERIAL-935',1,0,468,'Device label','ORIGINAL-PUSH','2026-11-28 11:30:03.654321','2026-11-28 11:30:03.123456','Return every device field',CAST('{"retained":true}' AS JSON)),
 (936,'SERIAL-936',0,0,468,'Inactive',NULL,NULL,NULL,NULL,NULL),
 (937,'SERIAL-937',1,1,468,'Already configured',NULL,NULL,NULL,NULL,NULL),
 (938,'',1,0,468,'Empty serial',NULL,NULL,NULL,NULL,NULL),
 (0,'ZERO',1,0,468,'Zero ID',NULL,NULL,NULL,NULL,NULL);
CREATE TABLE device_settings_by_business(device_setting_id BIGINT PRIMARY KEY,business_id BIGINT,setting_name VARCHAR(100),setting_value TEXT NULL);
-- Settings for the actual device business must not be used as a fallback.
INSERT INTO device_settings_by_business VALUES(1,468,'mode','wrong-business');
CREATE TABLE device_status(device_id BIGINT PRIMARY KEY,last_sync TIMESTAMP,last_status_update TIMESTAMP);
INSERT INTO device_status VALUES(935,'2000-01-01','2000-01-01');
CREATE TABLE device_activity(device_id BIGINT PRIMARY KEY,id_route BIGINT);
INSERT INTO device_activity VALUES(935,77);
