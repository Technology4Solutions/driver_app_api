DROP PROCEDURE IF EXISTS sp_recalculate_attendance_blocks;
DROP TABLE IF EXISTS employee_attendance_block_time;
DROP TABLE IF EXISTS employee_attendance;
DROP TABLE IF EXISTS users;
CREATE TABLE users (user_id BIGINT PRIMARY KEY,business_id BIGINT,status_id INT);
INSERT INTO users VALUES(10,7,1),(11,7,1),(12,7,1),(13,7,1),(14,8,2);
CREATE TABLE employee_attendance (
 employee_attendance_id BIGINT PRIMARY KEY AUTO_INCREMENT,user_id BIGINT,device_id BIGINT,
 access_type_id INT,traffic_type_id INT,attendance_type VARCHAR(100),attendance_date DATETIME,
 latitude VARCHAR(100),longitude VARCHAR(100),business_id BIGINT,is_system_generated BOOLEAN,
 generated_reason TEXT,status_id INT
);
CREATE TABLE employee_attendance_block_time (
 block_id BIGINT PRIMARY KEY AUTO_INCREMENT,user_id BIGINT,attendance_date DATE,
 block_start DATETIME,block_end DATETIME,metadata JSON
);
-- Test-only stand-in: verifies the handler calls the shared procedure after every
-- valid record. Production uses Cloud's existing procedure unchanged.
CREATE PROCEDURE sp_recalculate_attendance_blocks(IN p_user BIGINT,IN p_date DATE)
BEGIN
 DELETE FROM employee_attendance_block_time WHERE user_id=p_user AND attendance_date=p_date;
 INSERT INTO employee_attendance_block_time(user_id,attendance_date,block_start,block_end,metadata)
 SELECT i.user_id,p_date,i.attendance_date,o.attendance_date,
 JSON_OBJECT('attendance_ids',JSON_ARRAY(i.employee_attendance_id,o.employee_attendance_id))
 FROM employee_attendance i JOIN employee_attendance o ON o.employee_attendance_id=(
  SELECT n.employee_attendance_id FROM employee_attendance n
  WHERE n.user_id=i.user_id AND DATE(n.attendance_date)=p_date AND n.status_id=1
  AND n.attendance_date>i.attendance_date ORDER BY n.attendance_date,n.employee_attendance_id LIMIT 1
 ) WHERE i.user_id=p_user AND DATE(i.attendance_date)=p_date AND i.status_id=1
 AND i.traffic_type_id=1 AND o.traffic_type_id=2;
END;
